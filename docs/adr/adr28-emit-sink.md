# ADR 28: `emit` - Values from Any Action to a Stream's `each`

**Status:** Accepted, implemented; §1, §2 and §3 revised 2026-11-30 (the
typed sink), §2 and §3 again 2026-12-01 (the sink's room reused, the step
at the end of the stream parsed once; items kept past their turn are
ADR 29's). **Date:** 2026-11-18.
**Tests:** `tests/stream_emit_test.rs`, `tests/stream_sink_alloc_test.rs`,
`tests/stream_step_records_test.rs`; `tests/stream_each_test.rs` and the
other stream tests of ADR 27 unchanged.
**Raised by:** a format whose interesting values lie below the fold's
items - an event inside a document, a warning about one field - should not
have to build them into the item and take them apart again in `each`.
**Related:** ADR 20 (the state is not rolled back), ADR 27 §3 (the stream
driver, `#[stream(each)]`), ADR 29 (items kept past their turn).

## Context

`#[stream(each)]` (ADR 27 §3) hands the caller every item of the fold at the
top of the path, by reference, inside the item step where `commit` holds.
Everything below an item reaches the caller only through the item's value.
An action sees one thing beside its bindings: the context, `_state:
&mut ParseContext<S>`. So the way from a nested action to `each` runs
through the context.

What makes it more than a field: the stream driver runs a step more than
once. An attempt that touches the end of its window is parsed again with
more input; a failure is parsed again to diagnose it (`Pass::diagnose`); an
error further on replays the item before it (`record_chunk`, `replay_prev`,
`Pass::replay`). An action runs in every one of these. `each` must see what
the parse emitted once, and only for what the parse took.

## Decision

### 1. `_state.emit`, through `Act`

```rust
pub trait Emits<T> { fn emit(&mut self, value: T) -> bool; }
pub struct Act<'x, C: ?Sized>(pub &'x mut C);   // Deref<Target = ParseContext<_>>
impl<C: Ctx + ?Sized> Act<'_, C> {
    pub fn emit<T>(&mut self, value: T) -> bool where C: Emits<T>;
}
```

An action calls `_state.emit(value)`. In a grammar with a `#[stream(each)]`
rule `_state` is `&mut Act(&mut input.state)`: it reads and changes the
context as `&mut ParseContext` did, through `Deref`, and its `emit` goes to
the input's context `C`. A rule's context parameter is bound by the items
of the `each` rules that reach it, `__WgC: Emits<Item<'a>>`, where an action
that names `emit` lies at or below it (the rules in between pass their
context on); a rule no emit lies below takes nothing, so two `each` rules of
different item types share the whitespace and their tokens. A rule both
reach that emits cannot take both types, and does not compile. `T` is the
fold's item type **with its lifetimes**: an emitted item may view the input
as an item does. `each` keeps its signature,
`impl for<'a> FnMut(&Item<'a>) -> ControlFlow<B>`; an emitted value is shown
to it beside the items. `emit` returns whether an `each` will see the value:
`false` in every parse but an `_each` entry. A value of another type does
not compile (`tests/ui/emit.rs`).

Any other grammar binds `_state` to the `&mut ParseContext` itself, whose
`ParseContext::emit` drops the value and returns `false`; it panics while an
`_each` parse runs (`ParseContext::emitting`), where an emit that reaches
the context itself - `_state` bound by hand through `Ctx::cx_mut` - would be
lost.

### 2. The sink: per attempt, typed, in the step's context

`Emits<T>` is implemented for `ParseContext<S>` and `&mut C` for every `T`
(the value is dropped), and for `Emitting<C, E>` for its `E` alone:

```rust
pub struct Emitting<C, E> { pub cx: C, pub sink: Sink<E> }   // Ctx, as `cx`
pub struct Sink<E> { first: Option<E>, more: Vec<E> }
```

A step of an `_each` entry - an item, a prefix, a suffix - parses through
`rt::stream::emitting(input, |input| …)`: the input's position with its
context wrapped in an `Emitting` whose sink is new and empty, for this
attempt. `E` is the item type with the lifetime of the step's window, so an
emitted item borrows the buffer, or the input in memory, for the turn: no
count and no copy. Most items are never kept past their turn, so a count
on the buffer is taken only where `each` keeps one (ADR 29). The
first value is held in place, so a step that emits one allocates nothing.
The room for a second value and more is not dropped with the attempt: the
sink gives its emptied `Vec` back (`Sink::recycle`) to a `Spare` the
entry keeps, and the next attempt's sink starts from it
(`Sink::from_spare`). A `Vec` of the items of one window cannot be kept
for the next, whose lifetime differs, so `Spare` keeps the allocation
alone and hands it out for any element type of the same size and
alignment. A step that emits two values or more allocates once per parse,
not once per attempt (`tests/stream_sink_alloc_test.rs`).
An action between two steps emits into a sink of its own, typed by the
items with their lifetimes left to inference; what it can emit views no
window.

The first version (2026-11-18) erased the type: a `Box<dyn Any>` slot in
`ParseContext`, checked by `TypeId` on `push`, so every emitted type was
the item type with `'static` for its lifetimes (`emitted_type`). An item
that viewed the input could not be emitted. Typing the
sink by the context the step already passes through every rule needs no
new parameter on `ParseContext`, which the first version refused for
every user of the context; the bound is on the generated rules, which are
generic over their context `__WgC` in a grammar with a stream already.
It also needs no `unsafe`, and no `Sync` argument.

### 3. Handed on where the attempt is taken, inside the step

What a step emitted is handed to `each` inside the step, while the window
it views is there, at exactly the points where the parse takes what it
parsed:

* **an item**: in the `commit` branch, before the item's own tap - so a
  value emitted inside an item comes before it;
* **a step before or after the fold** (the prefix and suffix chunks of
  ADR 27 §3): where it matched and `rt::stream::taken` holds - not a replay,
  and the end of the window not touched unless it is the stream's. Whether
  it is the stream's the stream does not know until a read returns
  nothing, and parsing the step again after that read would run its
  actions twice, which only a snapshot of the state undoes (ADR 20: not
  taken in every mode). So `taken` asks the step's `Probe`: one read, the
  first time it is asked, into the free end of the buffer, past what the
  window and what was emitted view. Nothing comes: the attempt is the last
  and is taken as it is. Something comes: the attempt touched a window
  short of the stream's end and is parsed again, as any attempt that
  touched it is, and what the probe read is there for it, not copied.
  `tests/stream_emit_test.rs` (`a_step_that_ends_an_each_stream_is_parsed_once`)
  counts the actions of such a step under every mode;
* **the rule's action at each level of the path**: after it returned.

Everything else drops with the attempt's sink: an attempt parsed again with
more input, the diagnosing pass's replays (`Pass::replay`), an item attempt
that ends the fold. The driver holds nothing, so the discards, `set_aside`
and `restore` of the first version are gone, from the item loop and around
it.

A `Break` from `each` on an emitted value ends the parse as a `Break` on an
item does: inside a step it is `Fail::Stop` with the value kept in
`__broken`, which the generated code returns once the step came back;
after an action it returns `Ok(Break(b))` at once. In both cases nothing
after it is read or checked.

**An item that outlives its turn** is ADR 29's: `parse_<rule>_reader_each_held`
hands `each` a `Hold` beside every item, and keeping an item takes the one
count on its buffer.

### 4. What stays as it was

* Only the `_each` entries of `#[stream(each)]` rules generate the sinks and
  the drains. Every other grammar, and a `#[stream]` rule without `each`,
  generates the code it did; its emits go nowhere.
* What an action emits inside an item is what it writes to the state
  (ADR 20, SYNTAX.md *What backtracking does to it*): a branch that emits and
  then loses has still emitted, once its item is taken. Holding values per
  alternative would need a mark on every choice point of every grammar, the
  cost ADR 20 refused for the state.

## Considered and not done

* **A typed parameter** (`ParseContext<S, E>`, or the sink in `S`): breaking
  for every user of the context, for a feature few grammars use; the state
  route also makes the user write the drain. The typed sink of §2 is in the
  step's context type instead, which the generated rules are already
  generic over.
* **A counted handle on every emitted item** (an `Arc` per buffer and a
  `'static` item): an atomic count for what is a borrow for the turn, paid
  by every item although most are never kept; the count is taken only where
  `each` keeps an item (ADR 29).
* **Calling `each` from `emit` at once** (a `&mut dyn FnMut` in the
  context): unsound under the driver's retries - a value from an attempt
  that is parsed again, or diagnosed, would be seen twice - and the closure's
  lifetime would have to enter the context's type.
* **A separate emit type** (`each_emit: impl FnMut(&E)`): a second closure
  and a second type parameter on every `_each`, where the items and the
  values are usually one event type; a grammar that wants two kinds makes
  the item an enum.

Found on the way and fixed: an action of a `#[stream]` rule could not name
`_state` in the reader functions - the binding was spanned `mixed_site` and
so invisible to the user's tokens. It is now spanned at the call site, as in
memory.

## Consequences

* Public API: `Act`, `Emits` and `ParseContext::emit` (which drops); hidden:
  `Emitting`, `Sink`, `Spare`, `rt::stream::emitting`, `rt::stream::taken`,
  `rt::stream::Probe` and the field `ParseContext::emitting` (the first
  version's `emits: EmitSink` is gone). A struct literal of `ParseContext`
  without `..Default::default()` stops compiling, as with the hidden fields
  before it. `parse_<rule>_reader_each` keeps its signature, as do the
  slice and `str` entries'. A caller that binds `_state` by hand in an
  action of an `each` grammar, through `Ctx::cx_mut`, binds it as `Act` to
  keep its emits.
* Cost (callgrind `--branch-sim=yes`, 200 000 rows of `station12;345\n`,
  release, rustc 1.97.0, valgrind 3.22, 2026-11-30; Ir with the input's
  building, 3.21 M, included): a `#[stream(each)]` reader whose items view
  the input, 91.52 M at the first version (a310181) and 81.91 M now; one
  that emits a value per item, 113.32 M and 85.71 M; the same grammar's
  `parse_<rule>_str_each`, 69.42 M and 69.21 M; a `#[stream]` reader
  without `each`, 66.92 M and 66.91 M. Mispredicts within 0.3 % of each
  other throughout.
* User documentation: SYNTAX.md, *Values from any action: `emit`*, after
  `#[stream(each)]`.
* Where it lives: `src/winnow_grammar.rs` (`Emits`, `Emitting`, `Sink`,
  `Spare`, `Act`, `ParseContext::emit`), `src/rt/stream.rs` (`emitting`,
  `taken`, `Probe`, `Stream::chunk_each`, `Drop`),
  `winnow-grammar-macros/src/codegen/stream.rs` (`step_call`, `item_parse`,
  `each_tap`, `chunk_stopped`, `elided_type`, `stream_each_fn`) and
  `codegen/mod.rs` (`emit_items`, `emits_bound`, `state_binding`).
