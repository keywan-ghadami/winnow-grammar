# ADR 30: Text an Action Makes, Kept Beside the Input - `_state.shelve`

**Status:** Accepted, implemented. **Date:** 2026-12-05.
**Tests:** `tests/stream_shelve_test.rs`; the unit tests of `src/rt/pool.rs`
(`texts_stay_where_they_were_put`, `shelved_text_lives_as_long_as_its_buffer`,
`kept_and_sent_items_view_shelved_text`) and of `src/rt/reader.rs`
(`Shelved`), under Miri with both aliasing models; the pool's also under
ThreadSanitizer, and its `loom` model (ADR 29 *Checks*).
**Raised by:** a grammar whose action makes text of its own - a tag with its
escapes decoded - and emits items that view it: a slice of it, or several
items the same text. The action's `String` dies when the action returns, and
the item, typed `Item<'a>` with the window's lifetime (ADR 28 §2), cannot
view it: rustc refuses ("does not live long enough"), and the program
copies. An action that hands its text over whole moves it into the item (an
owned variant); that case needs nothing from the engine. This one does.
**Related:** ADR 27 §3 (the stream driver), ADR 28 (the typed sink, `Act`),
ADR 29 (the pool, `Hold`, `Kept`, `Sent`), `docs/performance.md`.

## Context

An item may view the input because the input outlives it: the reader's
buffer for the turn, a pool buffer for as long as a `Kept` counts it, the
input in memory for the parse. Text an action makes has no such owner. To
let an item view it, something the item's views already keep alive must
keep the text too, for exactly as long:

* **`_reader_each_held`** (ADR 29): an item lives as long as the count on
  the buffer it views - one turn, or as long as a `Kept` or `Sent` holds
  it, on any thread.
* **`_reader_each`**: an item lives one turn. The fold's step takes it as
  `for<'a> FnMut(A, Item<'a>) -> A`, so the accumulator holds no view, and
  `each` is lent it for the call.
* **`_slice_each`, `_str_each`** (the stream over an input in memory,
  `WHOLE`): the same driver, the same `for<'a>` step and `each`; the entry
  returns the rule's type, which names no lifetime of the input. No item
  outlives the parse call. `slice_passes` runs a second, diagnosing pass on
  a failure, a stream of its own.
* **Does any entry let an item outlive the parse call?** Only one besides
  the held one: `parse_<rule>` in memory, whose `impl Parser` over
  `ParseInput<'a>` returns `Item<'a>` with the input's lifetime. Nothing the
  engine has lives that long - the context is borrowed for less, and may
  be dropped before the input - so text kept there could only be leaked or
  kept by a store the caller hands in with lifetime `'a`, beside the input:
  a new signature for every entry in memory. Out of scope here (§4).

The measure is ADR 29's: nothing is copied for the text an item views, a
parse that keeps nothing pays nothing for the possibility, and no case of
the existing entries becomes slower.

## Decision

### 1. `_state.shelve(text)`, through `Act`

```rust
pub trait Shelves<'w> {
    fn shelve(&mut self, text: String) -> Result<&'w str, String>;
}
impl<C: Ctx + ?Sized> Act<'_, C> {
    pub fn shelve<'w>(&mut self, text: String) -> Result<&'w str, String>
    where C: Shelves<'w>;
}
```

An action calls `_state.shelve(text)` and gets a view of the text with the
lifetime of the input its rule reads. The name says where the text goes:
on the step's shelf, which ADR 29 already hands every step of a held parse
(`rt::stream::Shelf`, the buffer its window views) - now also the place for
the text. `keep` was the other candidate and is `Hold::keep`'s, which does
something else to something else. It takes a `String` because that is what
an action builds; its bytes do not move when the `String` does, so it is
kept as it is - `into_boxed_str` would reallocate where it has room to
spare.

`Shelves<'w>` is implemented for every context, as `Emits<T>` is (ADR 28
§2): `ParseContext<S>` and `()` give the text back, `&mut C` passes it on,
and `Emitting<C, E, H>` - the context of a step of an `_each` parse - hands
it to its shelf `H`, the third field, which is `()` unless the grammar
shelves. A rule whose action names `shelve` binds `_state` as `Act`, as
one below an emit does, and every generated rule that reaches it, the step
functions of a stream rooted in it included, is bound
`__WgC: Shelves<'a>`. The view is `Result`, not `&'w str` alone, because
the same rule runs in every entry and in most of them nothing keeps the
text as long as an item may view it (§4): there the action gets its text
back and decides - in all of them but the in-memory `parse_<rule>` an emit
goes nowhere either (ADR 28 §1), so `shelve` fails exactly where `emit`
would drop the value. `ParseContext::shelve` gives the text back too, for
a grammar without a stream, whose `_state` is the context itself.

### 2. The store: append-only, freed whole

```rust
pub struct Texts { held: UnsafeCell<Vec<String>> }   // neither Sync nor Send by &
impl Texts {
    pub fn put(&self, text: String) -> &str;         // for as long as `self` is borrowed
    fn clear(&mut self);
}
```

A text put is never moved or written: the `Vec` moves the `String`s, not
their bytes, so the views of earlier puts stay valid while later ones
arrive. Everything goes at once, where the store is held alone - `clear`
takes `&mut self`, `drop` owns it - so no view borrowed from `&self` is
alive then, and the borrow checker says so; no lifetime is extended past
what holds the store. `put` reaches the `Vec` through `&self` alone and
hands out no reference into it. One thread puts: `Texts` is not `Sync`,
and the pool's buffers, which are, put text only through a `Shelf`, which
now stays on the parsing thread. No `Arc`, no count per text or per view.

### 3. Where the store lives, per entry

* **`_reader_each_held`**: a field of each pool buffer (`Shared::texts`).
  A step's shelf is the buffer its window views, and its items' `Hold` is
  made from the same shelf, so a text shelved in a step lies beside the
  buffer the step's items are kept with. A `Kept` or `Sent` item that views
  it keeps it with the one count it takes on the buffer (ADR 29 §2): no
  second count, nothing per view. The texts go with the buffer's last
  count, as it goes back to the pool - on whatever thread drops it - and
  where the stream reuses a buffer no item holds in place
  (`Pool::go_on`, `Arc::get_mut`).
* **`_reader_each`**: the stream's one buffer becomes `rt::Shelved`, `Buf`
  with a `Texts`, whose shelf is the store with the window's lifetime. The
  texts go at the next read (`Buffer::reclaim`), where the stream drops
  what it no longer needs: nothing it keeps across a read views a window -
  values carried between steps may not (ADR 27 §3) - and a read takes the
  buffer as `&mut`.
* **`_slice_each`, `_str_each`**: the same `Shelved`; the input is read
  once, so the texts live for the pass and go with its stream. Items live
  no longer than the parse (Context), so that is as long as they may.

Only a grammar whose actions name `shelve` reads into `Shelved` and hands
its steps' shelves to `Emitting`; every other passes `()` and reads into
`Buf`, and its generated code is the code it was. A held parse hands its
steps the pool's `Shelf` already, for the `Hold`.

### 4. What stays out

* **`parse_<rule>` in memory** gives the text back: its items may outlive
  the call (Context), and nothing lives that long. What it would need is a
  store with the input's lifetime from the caller - `&'a Texts` handed in
  beside the input, say - in a new signature of every entry in memory.
* **The entries without `each`** (`_reader`, `_slice`, `_str`) give it back
  too. Their items live one turn, so the store of §3 would serve them; but
  nothing outside the fold sees their items, and their steps would need it
  passed for that alone. Where a grammar needs it, it is the same change as
  `_reader_each`'s, at no cost to the grammars that do not shelve.
* **An action between two steps** gets its text back: no window is lent
  there, and what it emits views none (ADR 28 §2, ADR 29 §2 -
  `Hold::owned()`). It emits what owns its text.
* **Bytes.** The store holds `String`s; a byte grammar's action may shelve
  text and view `as_bytes()`. A `Vec<u8>` beside it waits for a grammar that
  decodes to bytes that are not UTF-8.

### 5. An attempt the driver throws away keeps its text until the store goes

A step is parsed again where an attempt touched the end of its window, and
the diagnosing pass replays steps (ADR 28 §3); each run shelves again. The
text of the attempt thrown away is not dropped with it: it stays until the
store is freed - the buffer's last count, its reuse in place, the next
read. Dropping it with the attempt would need a mark at the start of every
attempt and a truncation where one is thrown away - two writes per item on
the hot path of every grammar that shelves, to save what is rare: an
attempt is thrown away at the end of a window, about once a read, and a
replay runs only on the way to an error. It would also need `unsafe` in
the driver, since the borrow of the window spans every attempt of a window
and the borrow checker could no longer prove that no view of the thrown
attempt's text is alive; dropping whole at `&mut` needs no such proof.

## Considered and not done

* **`&'w str` without `Result`**: `ParseContext` cannot keep text for the
  input's lifetime, so in the entries of §4 it would panic - a grammar's
  plain parse failing at run time - or the rules would not compile there,
  which would need the macro to leave out every entry of a grammar that
  shelves.
* **Leaking the text** (`Box::leak`): memory that grows with the input,
  without a bound, for a reader meant to parse input larger than memory.
* **A count per text** (`Arc<str>` in the item): an atomic per view, and an
  item type that differs from the one that views the input. The buffer's
  count already says how long the text must live (§3).
* **The store in `ParseContext`**: its borrow is shorter than the input's,
  and one store for the whole parse frees nothing of a reader's until it
  ends.
* **A store handed to every step of every entry** (`Buf::Shelf` the store
  for all): a shelf passed to every step, and dropped where it was not
  used, cost `slice_profile slice` 23 % (ADR 29 §2). Here only a grammar
  that shelves reads into `Shelved`.
* **Dropping a thrown attempt's text with it**: §5.

## Consequences

* Public API: `Shelves`, `Act::shelve`, `ParseContext::shelve`. Hidden:
  `rt::Texts`, `rt::Shelved`, the field `Emitting::shelf` and its type
  parameter `H = ()`, the parameter `shelf` of `rt::stream::emitting`;
  `rt::stream::Shelf` is no longer `Send` or `Sync`, and
  `Stream::whole` takes any buffer type. A struct literal of `Emitting`
  without `shelf` stops compiling; only generated code writes one.
* In a grammar with a `#[stream]` rule, a rule whose action names `shelve`
  binds `_state` as `Act`, as a rule below an emit does (ADR 28 §1): code
  that passes `_state` on as `&mut ParseContext` binds it through
  `Ctx::cx_mut` instead. A grammar that names neither generates what it
  did.
* What Nikaia's generated action calls:
  `match _state.shelve(text) { Ok(t) => /* items viewing t */, Err(text) => /* no view: owned, or nothing */ }`,
  in the action's own tokens - the macro finds the rules that shelve by the
  name `shelve` there, as it finds `emit`.
* Cost: see *Numbers*. A grammar that does not shelve: the counts of every
  existing profile, base against this change.
* User documentation: SYNTAX.md, *Text an action makes: `shelve`*.
* Where it lives: `src/winnow_grammar.rs` (`Shelves`, `Act::shelve`,
  `ParseContext::shelve`, `Emitting`), `src/rt/pool.rs` (`Texts`,
  `Shared::texts`, `Shelf`, `Pool::go_on`), `src/rt/reader.rs` (`Shelved`),
  `src/rt/stream.rs` (`emitting`, `Stream::whole`),
  `winnow-grammar-macros/src/codegen/mod.rs` (`shelve_rules`,
  `shelves_bound`, `state_binding`) and `codegen/stream.rs`
  (`each_buffer`, `shelf_param`, `shelf_arg`).

### Numbers

Measured with rustc 1.97.0 (2d8144b78, LLVM 22.1.6), valgrind-3.22.0;
release profile: codegen-units 16 (default), lto false (default).

**A grammar that does not shelve** (`scripts/compare-perf.sh`, base
5639175 against this change, both builds): every case of `cut_profile`,
`stream_profile`, `slice_profile`, `str_profile`, `param_profile`,
`span_profile` and `alt_profile`, and `held_profile`'s `none`, `str`,
`each` and `each_flat`, count the same to the instruction with 16 codegen
units, and within 2253 instructions (0.002 %) with one. The held cases
count 5937 to 10 771 more (0.005 % to 0.010 %; `held_flat` 0.0109 % with
one unit, below the tolerance with 16): the store in each pool buffer,
made, checked and dropped once per buffer - about 20 instructions for
each of the some 340 buffer changes - not per item.

**A grammar that shelves** (`examples/shelve_profile.rs`, 200 000 rows of
`station%2012;345`, the name decoded into a `String` per row). Per row is
the count less `none` (1.79 M, the input's building), over 200 000 rows:

| case | Ir | per row |
|---|---:|---:|
| `owned` (item the `String`, `_reader_each`) | 280.08 M | 1391 |
| `each` (item a view of the shelved text) | 276.83 M | 1375 |
| `str` (`_str_each`) | 286.55 M | 1424 |
| `held` (`_reader_each_held`, nothing kept) | 291.47 M | 1448 |
| `held_keep` (every item kept, dropped at once) | 301.27 M | 1497 |

Shelving costs less than the owned item it replaces in `_reader_each`: the
`String` is moved into the store and freed at the next read, in a batch,
where the owned item is freed after each turn. In memory every text lives
until the parse ends, so 200 000 of them are held at once: the allocator
gets no freed room back to reuse (49 instructions a row more than the
reader). A held parse pays the text the pool's way, freed per buffer.
