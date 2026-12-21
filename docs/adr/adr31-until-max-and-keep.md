# ADR 31: A Field's Length in the Grammar - `until(t; max: n)` and `until(t; keep: n)`

**Status:** Accepted, implemented. **Date:** 2026-12-21.
**Tests:** `tests/until_limit_test.rs` (in memory, text and bytes, the scans
the terminators take), `tests/until_keep_stream_test.rs` (a stream: a line of
4 MiB through a frame of 4 KiB, `\r\n`, invalid UTF-8 in the dropped part,
`max:` in a stream, a `max:` that falls to a `keep:`, a `keep:` in a rule
of its own, the lines a drop held, bytes), `tests/ui/until_keep.rs` (the
cut a `keep:` needs - in its alternative, at a call of its rule, outside a
`?` and a lookahead - and `keep: 0`).
**Raised by:** Nikaia #4528 (*Does a stream grammar read on past an item
longer than its cap?*). A VCF file may hold a `#CHROM` line of 300 MiB; a
stream grammar buffered it whole, or failed with "looked more than
`max_frame` bytes ahead", where the hand-written reader counts the line
from its head and reads on. Asking for a `@stream(resync:)` attribute was
turned down by the owner: the grammar should say what it wants of a field,
where the field is.
**Related:** ADR 27 §3 (the stream driver, `max_frame`, the edge), ADR 30
(`Shelved`, the buffer that keeps text beside the input), Nikaia
ADR-289 D13 (names of limits).

## Decision

`until` takes one option after a `;`:

* **`until(t; max: n)`** - a condition on the field. More than `n` bytes
  before `t` is **no match**, and the next alternative is tried. At most
  `n` bytes yield the field as `until(t)` does. A field of `n` bytes and
  no `t` up to the end of the input matches, as `until(t)` does there.
  The skip runs as without the option and its length is compared after:
  a field that fits costs one compare. In a stream, a field longer than
  `n` fails as soon as `n` bytes and the longest needle have arrived
  without `t`; it does not make the stream read on.
* **`until(t; keep: n)`** - **always matches**, and yields the field's first
  `n` bytes (in text, cut before a character `n` would split). The rest up
  to `t` is consumed. In a stream, the rest of a field the stream has not
  read to its end is **dropped as it arrives**, unbuffered: a field longer
  than memory costs its head and one block.

`n` is a Rust expression of the grammar's scope (a `const`, `2 + 1`), as
the bounds of ADR 26 are. `keep: 0` is refused: it keeps nothing, and the
position before a dropped part would be the position after it; to skip a
field, keep one byte and ignore it.

`max_frame` stays what it was: the bound on memory for everything the
grammar does not say about.

### Names

`max:` and `keep:` are not resource limits. Nikaia's ADR-289 D13 names a
limit of a resource `…_cap` (`item_cap`, the bound a stream holds), so that
a reader of a call sees a knob of the machine. These two say what the
*input* is: a field longer than `max` is not this field, a field is its
first `keep` bytes. They change what a grammar matches and yields, as
`{n,m}` does, so they take the words of a condition, not of a cap.

### The cut a `keep:` needs in a stream

A dropped part is gone. If a failure after the `until` backtracked to
before it, another alternative would read the field without those bytes,
and yield a wrong value where it should fail or match the whole. In a
grammar with a `#[stream]` rule, no failure after an `until(t; keep: n)`
may therefore go back to before it and parse on. The `until` stands
**behind a cut `=>`** in its sequence, or **right before one**:

```text
LINE = "#" => h:text(until(line_ending; keep: 64)) line_ending -> { … }
LINE = h:bytes(until("\n"; keep: 3)) => "\n" -> { h }
```

A cut makes a failure in the rest of its sequence an error
(`ErrMode::Cut`), which nothing catches - no alternative, and not
`recover` either. A failure after the sequence's end is a backtrack again,
and it goes out through sequences, groups of one alternative and rules of
one variant until a combinator catches it and parses on from where that
combinator began: an alternative with one after it, `?`, `*`, `+`, a
`fold`'s item, `peek`, `not`, the body of `recover`. If that began before
the `until`, it reads the field again. So:

* **At a call.** A cut in the rule of the `until` does not hold for its
  caller: `LINE = HEAD "!" | …` goes back into `HEAD` when `"!"` fails.
  A rule whose `until(t; keep: n)` ends it is called behind a cut or right
  before one (`h:HEAD => "!"`), where a failure could go back to an
  alternative. The error points at the call and at the `until`.
* **In `?`, `*`, `+` and a group of alternatives.** These catch a failure
  inside them before a cut outside sees it: `"#" => (until(…; keep: 4)
  "!")?` goes back to before the `until` when `"!"` fails. The cut stands
  inside them. A `keep:` that ends an item of a repetition is fine: the next
  item goes back to its own start only. (A repetition with a minimum above
  one, `p{3}`, fails from its start when an item is missing.)
* **Never in `peek`, `not`, `recover`'s sync, a separator or a
  terminator.** They go back by design.
* **A failure nothing catches ends the parse**, and reads nothing again:
  `file = fold(LINE, …) eof`, where `eof` fails, is fine.

The check follows the grammar, not the input: a grammar that could go back
into a dropped field does not compile, rather than read wrong bytes on a
long line nobody tested.

## How the stream drops

* **Only where it can.** `ParseContext::can_skip` is set by the driver for
  a step over a buffer that can drop (`Buf`, `Shelved`: `Buffer::SKIPS`),
  in a window that is not the last, with no drop in the buffer yet, and
  not in an attempt or a replay; never in `async` (whose `Pool` buffers are
  shared) and never over an input in memory (`WHOLE`). A terminator of
  single bytes (`"\n"`, `line_ending`, `("\t" | "\n")`) is needed: the
  drop finds it as it reads. A `keep:` without these reads the field into
  the buffer, as `until` does, bounded by `max_frame`.
* **The ask.** A `keep:` whose scan ran to the end of the window with its
  head full and nothing touched before it sets `ctx.skip` and touches the
  edge. The driver ends the step with `Stop::Skip`.
* **The drop.** `skip_through` reads on from the end of the window, finds
  the first terminator byte, and moves it and what follows over the bytes
  before it: those are the **hole**, `(index, length)` in the buffer. The
  `\r` before a `\n` is kept for `line_ending`; a trailing `\r` or an
  incomplete character is held back until the next read. In a text stream
  every dropped byte is checked: invalid UTF-8 is the error it is anywhere
  else, at its offset in the whole input.
* **The step again.** The step runs again over the buffer with the hole:
  the `until` sees its head, the end of the window, then the terminator.
  Every position past the hole is moved by its length -
  `ParseContext::pos`, `span_at`, the spans of `@`, `_span`, errors,
  excerpts, line and column. A drop never holds a `\n` that is a needle;
  one that holds another `\n` (`until(";"; keep: n)`) counts them, and the
  line after the last of them begins in the hole: its excerpt is shown
  from the hole's end, cut, with the column in bytes from the line's start.
* **One at a time.** A buffer has at most one hole; it is folded into the
  stream's base when the front of the buffer is dropped past it.

## Consequences

* `benches/vcf/grammar.nika` in Nikaia reads a `#CHROM` line of any length
  from its head, as the hand-written reader does, with no attribute.
* `max:` on a field the bench reads (REF, ALT) is one compare of a length
  the scan has already.
* The cut is a rule of the grammar, not of the input: a stream grammar that
  would backtrack into a dropped field does not compile, rather than read
  wrong bytes on a long line nobody tested.
