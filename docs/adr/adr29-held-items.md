# ADR 29: Items Kept Past Their Turn - `parse_<rule>_reader_each_held`

**Status:** Accepted, implemented. **Date:** 2026-12-01.
**Tests:** `tests/stream_held_test.rs`; the unit tests of `src/rt/pool.rs`
(copies counted, the wait, the stream's own buffers, reuse in place; they
run under Miri and ThreadSanitizer) and its `loom` model (*Checks*).
**Raised by:** a caller of `parse_<rule>_reader_each` that hands items to
another thread, or keeps some of them after `each` returns, has to copy
what they view: the item borrows the reader's buffer for its turn only
(ADR 27 §3, ADR 28 §2), and the stream reads into that buffer again.
**Related:** ADR 27 §3 (the stream driver, `#[stream(each)]`), ADR 28 (the
typed emit sink, items with their lifetimes), `docs/performance.md`.

## Context

An item of `_reader_each` is a view into the stream's one buffer, valid for
the call of `each` that shows it. After it the stream drops what it no
longer needs from the front of the buffer and moves the rest to its start,
and reads on behind it. That is what makes the reader cheap - one buffer,
reused in place, no count - and it is why an item cannot outlive its turn:
the bytes it views are moved and overwritten.

Keeping an item means the bytes it views must stay where they are while it
is kept, on whatever thread it is. The measure for how: nothing is copied
for an item that is kept, a parse that keeps nothing pays nothing for the
possibility, and no case of the existing entries becomes slower.

## Decision

### 1. A separate entry, a separate buffer type

`parse_<rule>_reader_each_held` is generated beside `_reader_each` for
every `#[stream(each)]` rule. It runs the same stream driver over another
buffer type: `rt::stream::Stream` is generic over `B: rt::Buffer`, the one
buffer reused in place (`Buf`) for every other entry, a pool of counted
buffers (`rt::Pool`) for this one. The driver's code is the same; the
choice is made when it is compiled, so the other entries execute the code
they did and pay no test for it.

A runtime choice of how buffers are counted - an enum in `Reading` with a
mode that counts nothing, one that counts with an `Rc`, one with an `Arc`,
and one that frees buffers in read order as a single holder reports its
progress - was the first version, and was taken out: every mode but the
first and the `Arc` lacked a public way to hold or release what it counted,
and each mode put its test into every step of every entry. The `Rc` mode
saves the atomic only, and the atomic is now paid only for an item that is
kept (§2), where it matters least. The read-order mode needs a protocol
between the holder and the stream that nothing here settles. What is left
is two buffer types, each complete: one buffer without a count, and the
pool with one.

### 2. The hold is a type, the count is taken where an item is kept

```rust
pub trait HeldItem: 'static {
    type Of<'a>;
    fn shorten<'s>(item: &'s Self::Of<'static>) -> &'s Self::Of<'s>;
}
pub struct Hold<'w, F: ?Sized>;            // Copy, invariant in 'w
impl<'w, F: HeldItem> Hold<'w, F> {
    pub fn keep(&self, item: F::Of<'w>) -> Kept<F>;
}
pub struct Kept<F: HeldItem + ?Sized>;     // on the parsing thread: !Send
impl<F: HeldItem> Kept<F> {
    pub fn get(&self) -> &F::Of<'_>;
    pub fn send(self) -> Sent<F>;
}
pub struct Sent<F: HeldItem + ?Sized>;     // Send where the item is
impl<F: HeldItem> Sent<F> { pub fn get(&self) -> &F::Of<'_>; }
```

`each` is `impl for<'a> FnMut(&Item<'a>, Hold<'a, <rule>_item>) -> ControlFlow<B>`.
The generated `<rule>_item` is the rule's item type as a family over the
lifetime of the input it views; `Hold<'a, _>` comes with every item and is
a borrow of the buffer the item's window views, for the turn: handing it
out costs nothing. `hold.keep(item)` takes one count on that buffer and
returns the item with it; nothing is copied. A caller cannot ask for a
hold where there is none, nor confuse one buffer's hold with another's:

* only this entry hands out a `Hold`, so there is no `Option` to find
  `None` in;
* `Hold<'w, _>` is invariant in `'w`, the lifetime of the window it was
  handed out with, so `keep` takes only items of that window (or values
  that view nothing, `'static`): no address arithmetic in the caller, no
  item kept with another buffer's count;
* `Kept` stores the item as `Of<'static>` and hands it out only as
  `Of<'s>` for its own borrow `'s`. That is sound only for a type
  covariant in its lifetime, which `shorten` - the identity, generated -
  makes the compiler check. An item type invariant in `'a` does not
  compile with `#[stream(each)]` (no such grammar is known).

`Kept` implements neither `Clone` nor a `Debug` for `'static` alone: an
impl the user writes for `Of<'static>` must not be reachable with the
stored item, which would let it keep the item's views as `'static`.
`Debug` is implemented for every lifetime (`for<'s> Of<'s>: Debug`).

A value an action emits between two steps (ADR 28 §2) views no window - a
value kept from one step to the next may not borrow the input (ADR 27 §3) -
and comes with `Hold::owned()`, which counts nothing.

The count is an `Arc` on the buffer. It is taken once per kept item and
dropped with the `Kept`; nothing else in the stream counts: a step gets
the buffer it reads as a plain borrow (`Shelf`), so an attempt, a window
or an item that is not kept costs no atomic operation. What a step gets is
the buffer type's (`Buffer::Shelf`): the one buffer of every other entry
hands its steps `()`, which is no argument once compiled - a shelf
passed to every step, and dropped by a wrapper closure in the other
entries, cost `slice_profile slice` 23 % until it was taken out.

### 3. A kept buffer is read on into, past what is kept

A buffer is a raw allocation in an `Arc` (`Shared`). What has been read into
it is never written again while anyone else counts it; the stream reads
on into the free end of the same buffer, which no item views. Only when the
buffer is full does the stream go on (`Pool::go_on`):

* it copies what lies from the start of the step it has not finished - the
  token the full buffer cut, with the space before it - to the start of
  another buffer, **once**, and nothing before it;
* what it still needs before that point - the previous item, the steps a
  diagnosis may replay, the start of the line for an error's excerpt -
  stays in the buffer it left, which the stream keeps "behind" and reads
  where it is. Everything parsed from a position before the cut was parsed
  in a window that ended where the stream had read to when it left the
  buffer, so a replay from there sees the same bytes; a window that starts
  in a buffer behind ends there and is not the stream's last;
* where no item holds the buffer and nothing before the cut is needed, the
  cut step moves to the start of the same buffer instead;
* a new buffer is written once: the cut step with `extend_from_slice`, then
  the room after it zeroed for the reads to come; a buffer given back is
  reused as it is. Never zeroed and then overwritten;
* a buffer holds two reads, so that the read after a full one leaves room
  for a step's probe (ADR 28 §3) and needs no change.

A step longer than a buffer grows into a buffer twice as large at each
change: each change copies the cut step once, together fewer than twice its
bytes. Positions stay relative to the oldest byte the stream keeps; a
buffer behind goes when nothing the stream needs lies in it.

**The line an error's excerpt shows keeps at most 256 bytes**
(`rt::reader::LINE_KEPT`), in both buffer types. What the stream still
needs is rounded back to the start of its line only where that line began
at most that far before; a line that began further back is dropped up to
what is needed like any other byte, and its excerpt is built from the line
number, the column counted in bytes from the line's start (both counted as
bytes go) and the bytes still kept, marked `Excerpt::truncated` and
rendered with a leading `…`. Before, the whole line was kept, up to
`max_frame` (16 MiB): on input without a newline the one buffer of
`_reader_each` held everything read and moved it at every growth (1.5
bytes moved per input byte), and the pool held every buffer behind, only
for the 48 characters before the caret a rendered excerpt shows (256 bytes
hold them in any UTF-8). The other way - copying a bounded tail of the line
into a side buffer whenever its start is dropped - would copy on every drop
for an error that mostly never comes; this one copies nothing.

The start of a line is searched for once per byte: both buffer types
remember how far they have searched and the last `\n` found. Before,
every read searched all that was kept back to its start again: on input
without a newline a search quadratic in its length (in `Buf` as well).

### 4. A pool that is all held waits, or fails where waiting is for good

`Reading::buffers` (default 4, at least 1) is how many buffers the items
may hold that the stream is done with. When the stream must go on and the
items hold that many, it waits on a condition variable until an item is
dropped and its buffer comes back, then reads into that buffer. Buffers the
stream itself keeps behind do not count, so it never waits for itself.

Waiting is the one behaviour whose outcome does not depend on timing: the
parse's answer is the same whether the consumer is fast or slow, only its
duration differs. An error when the pool is full makes the answer depend on
when the consumer drops what it holds; a pool that grows instead makes the
memory depend on it, without a bound.

But the parsing thread cannot drop what it holds while it waits. So where
an item lives is in its type: a `Kept` stays on the parsing thread
(neither `Send` nor `Sync`), and `Kept::send` makes it a `Sent`, which may
go anywhere. Each buffer counts the `Kept` items that view it (`local`, an
atomic only for `Sync`: written by the parsing thread alone, with a load
and a store), and the pool remembers, as `Weak`, the buffers it let go
while items held them. When it would wait, it counts rather than looks.
Every buffer the pool made is the stream's, home, held by items, or on its
way home: its last item is gone but it is not back yet. Only one held by a
`Kept` cannot come back. A buffer on its way home no longer upgrades, so a
pool that looked for one that can come back would miss it, and would fail
where the buffer arrives a moment later (found by the Loom model,
*Checks*). So it fails only where every buffer besides the stream's is held
by a `Kept`, with an I/O error that names `Reading::buffers` and
`Kept::send` - the parse fails at the read, as for any read error. The
verdict cannot turn wrong while it waits: only the parsing thread makes a
buffer local, and a buffer that could come back stays one until it does,
which wakes the wait. Nor does it depend on timing: it depends on what the
parsing thread keeps alone. Exactly, it fails only where the kept items
view more than `buffers` buffers besides the one being read into. A buffer changes only when less than half a read
is left in it, so each takes in at least half a block of input that no
other buffer holds, and items that began within
`(buffers - 1) * block / 2` bytes before the item just shown view at most
`buffers` of them: a caller that keeps only those on the parsing thread
never fails (`rt::pool` tests `items_kept_within_the_bound_never_fail`,
`items_kept_past_the_bound_fail_rather_than_wait`). A caller that keeps
everything sets `buffers` as high as it needs.

## Checks

The pool is the crate's unsafe code shared across threads; CI checks it
four ways besides its tests (`.github/workflows/ci.yaml`):

* **Miri, under both aliasing models** (job *Miri*, a matrix): the unit
  tests of `rt::pool` and of `rt::reader` (`Shelved`, the store of
  `_reader_each`) under Stacked Borrows and under Tree Borrows, with
  `-Zmiri-strict-provenance`. Miri sees every access to the buffers' raw
  bytes and to the texts, on whichever thread, and reports undefined
  behaviour and data races in the interleavings it happens to run. The
  tests shrink under `cfg(miri)`.
* **Loom** (job *Loom*): the protocol between the parsing thread and the
  threads that hold sent items, under every interleaving up to three
  preemptions (`LOOM_MAX_PREEMPTIONS=3`), and every result a weak memory
  ordering allows. Built with `--cfg loom`, the pool's `Arc`, atomics,
  `Mutex` and `Condvar` are `loom`'s, through `src/rt/sync.rs`; a build
  without the flag compiles to what it did, instruction for instruction
  (`scripts/compare-perf.sh`). `loom` 0.7 has no `Weak`, which the pool
  keeps of the buffers it let go, so `Arc` and `Weak` there are `std`'s
  counting on `loom`'s atomics, with `std`'s orderings. What `loom` cannot
  see by itself - raw bytes, the texts behind std's `UnsafeCell` - is
  marked with `loom` cells beside it: an item's reads of its buffer, the
  buffer's being written over or freed (`Shared::viewed`,
  `Shared::overwritten`), and a buffer's texts put, cleared and dropped
  (`Texts::access`) are accesses the model checks; outside `loom` they
  are nothing. The
  model (`rt::pool::loom`): an item kept with a shelved text and sent to
  another thread while the stream reuses the buffer in place or goes on in
  another; two items of one buffer on two threads, dropped in either
  order, the buffer home once; an item kept for good beside a sent one,
  the stream waiting for the sent one's buffer.
  `RUSTFLAGS="--cfg loom" LOOM_MAX_PREEMPTIONS=3 cargo test --release --lib rt::pool::loom`.
* **ThreadSanitizer** (job *ThreadSanitizer*): `tests/stream_held_test.rs`,
  `tests/stream_shelve_test.rs` and the unit tests of `rt::pool`, built
  with `-Zsanitizer=thread` over a std built with it (`-Zbuild-std`): the
  races of real threads on real hardware, where Miri runs one
  interleaving.
* The nightly of Miri and ThreadSanitizer is pinned (`NIGHTLY` in the
  workflow) for the reason the stable toolchain is.

## Considered and not done

* **A view on the whole buffer per step** (`Option<&BufView>` beside every
  item, the caller computing ranges by address): keeps far more than the
  item, and leaves the caller arithmetic the type can do (§2).
* **Moving what the stream still needs to a free buffer** at every change -
  the previous item, replays, the line's start - rounded to the line's
  start: copies what is still there unchanged, and on input without a
  newline copies everything read so far at every read. §3 copies the cut
  step only.
* **A count per attempt or per window**: an atomic operation on the hot
  path for every item, kept or not. §2 counts only what is kept.
* **The pool full as a parse error**, whatever holds it: §4. It fails
  only where waiting would be for good.
* **A timeout instead of the check**: the answer would depend on timing,
  and a slow consumer would read as a stuck one.

## Consequences

* Public API: `rt::HeldItem`, `rt::Hold`, `rt::Kept`, `rt::Sent`; a function
  `parse_<rule>_reader_each_held` and a type `<rule>_item` per
  `#[stream(each)]` rule; the field `Reading::buffers`. Hidden:
  `rt::Buffer` (with `Buffer::Shelf`), `rt::Buf`, `rt::Pool`,
  `rt::stream::Shelf`, `Hold::new`, `Hold::owned`.
* `_reader_each` and every other entry read into one buffer as before; the
  driver became generic over the buffer, with `Buf` the default.
* Cost: `examples/held_profile.rs`, 200 000 rows of `station12;345` in
  blocks of 4 KiB (about 340 buffer changes). See the table below.
* Where it lives: `src/rt/pool.rs` (`HeldItem`, `Hold`, `Kept`, `Sent`, `Shared`,
  `Pool`), `src/rt/reader.rs` (`Buffer`, `Buf`, `Reading::buffers`),
  `src/rt/stream.rs` (`Shelf`, the generic `Stream`), and
  `winnow-grammar-macros/src/codegen/stream.rs` (`stream_held_fn`).

### Numbers

Measured with rustc 1.97.0 (2d8144b78, LLVM 22.1.6), valgrind-3.22.0;
release profile: codegen-units 16 (default), lto false (default).
Instructions per row are the count less `none` (3.21 M, the input's
building), over 200 000 rows. Bytes copied are what the buffers moved or
copied, counted by the tests' counter (`rt::reader::copied`) on the same
input and blocks; for `Buf` its growth counts as a move of all it held,
which a `realloc` may spare.

| case | Ir | per row | bytes copied per input byte |
|---|---:|---:|---:|
| `str` | 99.21 M | 480 | 0 |
| `each` | 109.64 M | 532 | 0.0078 |
| `held` | 109.39 M | 531 | 0.0020 |
| `held_keep` | 119.40 M | 581 | 0.0020 |
| `held_view` | 116.41 M | 566 | 0.0020 |
| `held_all` | 127.00 M | 619 | 0.0020 |
| `each_flat` | 110.74 M | 538 | 0.0060 |
| `held_flat` | 110.47 M | 536 | 0.0020 |
| `held_view_flat` | 117.49 M | 571 | 0.0020 |

The held parse costs no more than `_reader_each`: the window and shelf
of the buffer a step starts in are looked up once per step, not per item.
Keeping an item does about 13 instructions of work, its count taken and
dropped and the `Arc` cloned and dropped; what `held_keep` and
`held_view` show beyond that is the caller's closure, inlined into the
loop, which LLVM compiles differently once it keeps something (a closure
that chose its case at run time and was not inlined measured `held` at
558 and `held_keep` at 568). Against the parse in memory (`str`), a
stream costs 52 instructions a row: the edge check at the window's end
and the loop's checkpoint per item. `held_all` keeps all 200 000 items
in a `Vec` and lends as many buffers as the input fills. Its copies are 343 changes of about 16 bytes - the cut row
and the space before it - with or without newlines, with or without a
view held for good. `_reader_each` moves the cut step and, on rows with
newlines, the line before it, at most 256 bytes. Before the line kept was
bounded (§3), `each_flat` kept all it read and grew its one buffer to hold
it: 112.85 M, 1.50 bytes moved per input byte; before the line was
searched once, 1126 instructions a row.
