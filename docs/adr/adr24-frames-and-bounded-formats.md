# ADR 24: Frames — Parsing an Input in Pieces, and What a Bounded Format Buys the Parser

**Status:** Accepted. Part I is in force as implemented; Part II §8, §8a,
§8c, §8d, §8e, §12, §12a, §12b and §12c are implemented, §9 was measured and rejected, and
§8b's rejection is superseded by §8c. **Date:** 2026-10-18.
**Supersedes:** ADR 16, now withdrawn. Everything of it that still holds is
here, brought up to date (§2 and §3 had drifted from the code). Its sections 1
to 5 keep their numbers, so a reference to "ADR 16 §4" in the history reads as
§4 here. Its §5a is §6 and its §6 is §7.
**Tests:** `tests/frames_test.rs` (the split, split + parse + merge against the
sequential parse, the driver), `tests/ui/frames.rs` (what the check rejects),
`tests/fixed_run_test.rs` (§8: the indexed match against the element-by-element
parse on every string up to six characters, `dec<T>` included; §8d: a run
that takes in a called rule, against the same rule called; §8e: each string
again with a tail no element matches, so that both copies of a run are
taken),
`tests/lit_byte_test.rs` (§8a: every rule run with and without the fast pass,
on every string up to six characters), `tests/scan_cut_test.rs` (§12-§12b:
the scans against the position-by-position path, over text and bytes, short
and long inputs), `src/rt/find.rs` (§12b: the static searcher against
`memchr2`/`memchr3`; §12c: `fields` against one search per field),
`tests/field_run_test.rs` (§12c: each fused run against the same run with
the fusion broken, in memory and in a stream fed a byte at a time and split
in two at every byte), `codegen/fields.rs` in the macros crate (§12c: which
runs are fused). Where the tests and this ADR disagree,
this ADR wins.
**Measured on:** Nikaia's `examples/1brc.nika`, the workload that raised
Part II ([Nikaia#392](https://github.com/Nikaia-Language/Nikaia/issues/392));
§10 has the method.
**Related:** ADR 14 (the shared context), ADR 15 (a grammar states its
contract, the tooling checks it), ADR 17 (the fast pass and the diagnosing
pass), ADR 19 (`_pieces` and `_pieces_with`), ADR 21 (merging across pieces),
ADR 23 (deferred decoding).

# Part I — Frames

## Context

A parser reads its input front to back on one core. For a large, regular
input — a log, a measurement file, a data export — that is the whole cost, and
the machine has more cores than one. The obvious remedy is to cut the input
into pieces and parse the pieces in parallel. The obvious problem is that a
blind cut lands somewhere inside a record, and whether the two halves parse to
the same total as the whole depends on the data.

winnow-grammar's stance elsewhere (ADR 15) is that a grammar states its
contract and the tooling checks it. The same is wanted here: a grammar should
be able to *say* where it may be cut, and the claim should be *checked* at
compile time, so that a wrong total is a compile error and not a bug report
from a file that happened to have a space in the wrong place.

The first design did the checking, and additionally made the generated parser
conform: an `until(";")` reached from a `"\n"` frame was silently generated as
"until `;` or newline". The grammar did not say that. The same rule text then
parsed differently in two grammars, a rule shared between a frame and
something else changed behaviour for the something else, and the code
generator carried a per-rule mutable "current boundary" to do it. For a
feature whose whole point is that the grammar is believed only after it is
checked, an unwritten rewrite of the grammar is the wrong tool.

## 1. A frame is a claim, and the claim is checked — never repaired

A rule marked `#[frame]` claims that an occurrence of it can be found from any
byte offset by scanning forward to the next **boundary**: the literal the rule
ends in (inferred), or the one named in `#[frame(boundary = "\n")]`. Every rule
reachable from the frame is walked, and each construct that consumes input is
either **safe** or **rejected** with the rule and the pattern named:

| construct | verdict |
|---|---|
| a literal without the boundary in it; a built-in whose alphabet cannot include it (`digit1`, `ident`, …); lookahead | safe |
| `until(t)` whose terminator **covers** the boundary — one alternative is `frame_end`, the boundary literal or a prefix of it, or `line_ending` for a newline boundary | safe |
| a literal containing the boundary; a built-in that can consume it (`any`, `multispace0`); the implicit whitespace of a syntactic rule | rejected |
| `until(t)` that does not cover the boundary | rejected — the message says `until(… \| frame_end)` |
| `recover(…)` | rejected — the skip would have to stop at the boundary and the sync token would have to consume it; recover per frame with an alternative instead: `(item \| until(frame_end)) frame_end` |

A frame must end in its boundary, so that every frame ends exactly at one and
the piece that finds a frame's end is the one that owns it.

Nothing the check does changes what a pattern means. `until(";" | frame_end)`
says what the parser does, and it does that wherever the rule is used. This
costs the flagship grammar one alternative in one rule.

**`frame_end`** is the built-in that names the boundary of the enclosing
frame, so the boundary is written once — in the attribute — and referenced,
not copied. As a parser it matches the boundary; as an `until` alternative it
covers it by construction, so neither the check nor the generator has to
recognise that a literal happens to equal the boundary. It resolves
*statically*: the reachability walk assigns each rule the boundary of the
frame that reaches it, a rule that writes `frame_end` without being reached
from a frame is an error, and one reached from two frames with different
boundaries is an error — that rule is part of one frame's format. The literal
form (`until(";" | "\n")`) stays legal and means the same. The generator
keeps one piece of per-rule state for this, what `frame_end` stands for in the
rule being generated; it resolves a name the grammar wrote and never rewrites
a pattern the grammar did not.

`#[frame(…, unchecked)]` skips the walk. It is the `unsafe` of this feature:
the author asserts the invariant, and the word is greppable. It exists because
of §5.

## 2. `par_fold` is `fold` plus a merge, and it skips nothing

`par_fold(rule, init, step, merge)` folds over a frame rule and must be the
whole body of its rule. That rule skips no whitespace — not at its entry
point, not at its start, not between its items — whatever its name says: a
lowercase `par_fold` rule is lexical in all but name. Every other rule's entry
point skips whitespace around the input, and that was a wrong total in the
first design: the per-piece parser *is* the entry point, so the skip ran once
per piece instead of once per input, and a frame beginning with a space lost
the space in the piece that happened to start there. The same held one level
in, until `c61915e`, for the skip a syntactic rule makes at its start and
before every repeated item: at one piece a station ` b` lost its blank and a
blank line between rows passed, cut into pieces the blank stayed and the blank
line failed.

The property `par_fold` promises is that pieces and the sequential parse agree
on every input, including the ones both reject; a trailing blank line is
therefore an error in both rather than tolerated in one. Its items are
independent of one another and of any state, which is also what lets the
diagnosing pass replay only the item the fast pass stopped in (ADR 17,
`rt::entry_framed`).

## 3. Parallelism is the caller's to switch, size, or turn off

A `par_fold` rule generates, next to its parser:

- `frames_<rule>(input, n) -> Vec<Range<usize>>` — the cut (a `#[frame]` rule
  gets this one too);
- `merge_<rule>(a, b)` — the merge it was given;
- `parse_<rule>_pieces(input, &context, how)` — the driver: cut, parse every
  piece with a clone of `context`, merge in order, and report a failing
  piece's error at its offset in the whole input;
- `parse_<rule>_pieces_with(input, new_context, how)` — the same driver with a
  context *built* per piece, for a `user_state` that must start empty in every
  piece (ADR 19).

`how` is `rt::Parallelism`: `Off` (no cut, one parse — identical to
`parse_<rule>()`), `Pieces(n)`, or `Auto` (one per available core). Threads
come from the optional `rayon` cargo feature; without it the same driver runs
the pieces in sequence — the same cut and the same answer, which is what a
test uses to check the split without a thread pool. Thread count is rayon's
global pool's to configure; piece count is `Parallelism`'s. `frames_…` and
`merge_…` stay public so that a caller with its own executor needs nothing
from this crate but the cut and the merge.

Cloning one context into every piece shares its interner, because the
interner inside is an `Arc`: symbols from two pieces mean the same thing,
which is ADR 14's shape. Each piece parses through the rule's own entry, fast
pass first, diagnosing replay only for a piece that fails (ADR 17).

## 4. UTF-8 is a guarantee of the split, not a restriction on it

The split works on bytes: `rt::frames_bytes(&[u8], &[u8], n)`, with
`rt::frames(&str, &str, n)` as its `&str` view. A valid UTF-8 boundary can only
match at a character boundary, so every range is one; that is a consequence
of the input being `&str` and costs nothing. There is no knob for it because
there is nothing to trade: a `&str` cannot be sliced mid-character. Should a
byte-oriented input type arrive, the primitive it needs is already the one in
use. The one restriction that *is* a judgement call — the conservative overlap
rule that rejects any literal sharing a character with a multi-character
boundary — is overridden by `unchecked`, not by a second rule.

The same argument, one level down, is why a character class can be scanned as
bytes (ADR 23) and why §8 may cut a `&str` after an element it matched by
byte.

## 5. The open flank: what the frame definition cannot say yet

A boundary is a byte string. Formats exist whose cut points cannot be found by
looking for one:

- **quoted fields** — CSV, where a newline inside `"…"` is data. The scan
  would have to track quote parity (a prefix-xor over the piece, which SIMD
  does well, but it is a *stateful* pre-scan, not a search);
- **a start pattern** — records that end in a common byte but begin
  recognisably (`\n` followed by a digit, a timestamp, a sync word), where the
  right cut is "boundary followed by start" and the check would have to prove
  the start cannot occur mid-record;
- **escapes** — a boundary preceded by `\` that is not one;
- **a scanner of the author's own** — for anything else, a function that
  returns the cut points and is trusted the way `unchecked` is.

The attribute is a **keyed list** — `#[frame(boundary = "\n")]` — so that each
of these is another key (`quote = "\""`, `start = digit`, `escape = "\\"`,
`scan = my_fn`) and none of them changes what the existing keys mean. The
positional forms `#[frame = "\n"]` and `#[frame("\n")]` are rejected with a
pointer to the keyed one, so that no second positional meaning has to be
invented later. `rt::frames_bytes` is the primitive each of those scanners
would replace or wrap. Until one exists, a grammar for such a format uses
`unchecked` and says so in the grammar.

## 6. Where the check stops: opaque parsers are the author's responsibility

The walk reasons about what the *grammar* says. Three things it cannot see
into, and does not pretend to:

- a **hand-written parser reached by path** (`super::word`, `Alias::rule`) —
  the documented way to plug Rust into a grammar;
- an **`extern rule`** — a name and a return type, with the parser supplied
  elsewhere;
- **any bare name** in a grammar with a glob `use …::*`, because that already
  switches off the "undefined rule" check that would otherwise resolve it.

For these the check has nothing to walk: the parser is Rust, and whether it can
consume the boundary is a fact about code the grammar does not contain. So the
frame guarantee covers the grammar and stops at that edge — **whether such a
parser is safe to cut around is the developer's to know, not winnow-grammar's
to certify.** A `par_fold` over a frame that reaches one is only as sound as
that parser is.

There will be no key to declare it safe. A `consumes_no_newline` annotation
would read like a checked claim while being exactly the opposite — an
unverifiable promise, and a second one next to `unchecked`, which already says
"the author asserts this" for the whole frame and is greppable. One escape
hatch that is honest beats two that look like guarantees.

What the check *can* do at that edge it does: a rule the grammar defines is
walked, and a built-in it does not know is assumed to consume anything
(`builtin_may_consume`'s `_ => true`).

## 7. Where the check runs — once

`frame::check` runs in the model's validator, where its errors are reported.
The validator returns what it established (`validator::Validated`: the frames
and the grammar analysis), `parse_grammar` hands it on as `ParsedGrammar`,
and the code generator takes that whole. Nothing is analysed twice, and the
generator has no way to disagree with the validator about which rules are
frames. This is the shape to build from the start for any analysis that both
diagnostics and generation consume: one analysis, one result, passed on.

# Part II — What a bounded format buys the parser

## Context

The 1BRC grammar declares more than the generated parser used:

```text
rule NAME   -> &'a str = s:until(";" | frame_end) -> { s }
rule TENTHS -> i32     = neg:"-"? whole:digit{1,2} "." frac:digit -> { … }
#[frame(boundary = "\n")]
rule MEASUREMENT       = name:NAME ";" => temp:TENTHS frame_end -> { … }
```

Measured against a hand-tuned loop (Nikaia's `benches/brc`, `tuned`), the
difference was put down to two shapes
([Nikaia#392](https://github.com/Nikaia-Language/Nikaia/issues/392)):

- **Fixed width.** `"-"? digit{1,2} "." digit` is three to five bytes. The
  generated parser read it element by element — a repetition with a
  checkpoint per digit — where `tuned` indexes into the bytes.
- **One search per line.** `until(";" | frame_end)` is one `memchr2` per line,
  where `tuned` runs one `memchr` over the whole file and walks back from the
  end of each line to the `;`.

Each was built and measured on its own (§10). The first is kept; the second is
not, and why is the larger part of what this records.

## 8. A run of fixed-shape elements is matched by index

**Decision.** In a lexical sequence, wherever two or more of these stand next
to each other —

| element | its binding |
|---|---|
| a string or char literal (non-empty) | `&'a str` |
| `"…"?` | `Option<&'a str>` |
| the built-in `digit` or `hex_digit` | `char` |
| `digit?`, `hex_digit?` | `Option<char>` |
| `digit{m,n}`, `hex_digit{m,n}` with `n ≤ 16` | `&'a str` |
| `dec<T>(digit{m,n})` where `n` digits always fit in `T` (§8c) | `T` |

— the generator emits one indexed match over the unconsumed input's bytes
(`rt::rest`) and, if it matches, a single advance (`rt::advance`). The values
the bindings get are the ones the elements' own parsers would have produced,
cut from the same input. `codegen/fixed.rs`.

**Only the fast pass's accepting path is new.** Three things keep the
observable behaviour where it was:

1. *A failed indexed match changes nothing.* The input has not moved, and the
   elements run again exactly as they were generated before — so the failure,
   its position, and a `cut` after `=>` come from the code that produced them
   before.
2. *The diagnosing pass never takes the indexed path* (`__WgEr::RECORDING`). An
   optional element that did not match leaves "also possible here" behind in
   the context; the indexed match has no business knowing that, and the first
   version, which ran in both passes, lost exactly that note. The equivalence
   test found it on the empty input.
3. *Acceptance is the same.* Each element is greedy in both, and a sequence
   does not backtrack into an element that matched: `digit? digit{2}` on `12`
   fails both ways, because `digit?` keeps its digit.

`tests/fixed_run_test.rs` runs five rules twice — as written, and with `""`
between the elements, which matches everywhere and breaks every run — on every
string of up to six characters over `- 0 9 . x é ;` and requires the same
value, the same consumed length and the same rendered error.

**Cutting the `&str` is safe** for §4's reason: every element accepted ends on
a character boundary, an ASCII digit or a whole literal.

**Measured.** 676 → **608** instructions per row (−10 %), branch mispredictions
4.56 → 4.21 per row. On the clock it does not show: 0.426 s against 0.427 s,
pinned to one core, best of 25 over 8 million rows. §10 says why.

**Measured again downstream**, when Nikaia moved its pin to this commit
(Nikaia 0.0.418, both sides built by its own compiler, no `[patch]`): 587 →
**566** instructions per row (−3.6 %), 0.395 s → 0.390 s on one core, inside
the noise. Those two builds still carried `debug-assertions` from Cargo's
`dev` profile, which Nikaia's generated profile inherited until 0.0.419, and
with them the standard library's precondition checks in every inlined
function; the numbers in §8a and §8b are taken without (§10).

It stays because it costs nothing at run time that it does not repay, removes
work rather than moving it, and the rule it applies is local — a run of
elements in one sequence, decided from those elements alone. Which rule a run
may reach into is §8d's.

## 8a. A one-byte literal is compared as a byte

**Decision.** A literal of one ASCII byte - `";"`, `','`, a `frame_end` whose
boundary is one byte - is `rt::lit_byte` in the fast pass: the first byte
compared, one byte consumed with `next_token`. winnow's `literal` compares a
`&str` pair by pair in a loop and then cuts with a character-boundary check,
which for one byte is most of the cost of a separator. The diagnosing pass runs
`literal` with its expectation, as before, so every error and every message is
the one it was. `tests/lit_byte_test.rs` runs each rule with and without the
fast pass (`Diagnose::Eager`) on every string of up to six characters over
`a ; , . \n ␠ é`, lexical and syntactic rules, optional and repeated
separators, and `frame_end` under a `par_fold`, and requires the same value,
the same length consumed and the same message.

**Measured** (Nikaia's `examples/1brc.nika`, its 0.0.419 profile - §10): 438 →
**418** instructions per row, mispredictions 4.55 → 4.35. With §8b's `dec`
written in the grammar, 417 → **390**.

## 8b. `dec<T>(digit{m,n})` is the value, and stays `rt::dec`

`dec<T>(p)` reads the text `p` matched as a `T`, and a fixed-width numeric
field is what it was made for. Written in the 1BRC grammar -
`whole:dec<i32>(digit{1,2})` instead of the text and a `chars()` loop in the
action - it is worth 439 → 418 instructions per row and 4.42 → 3.82
mispredictions on plain Rust with Nikaia's profile, and in Nikaia with §8a,
417 → 390.

Folding it into §8's indexed match, the value accumulated while the digits are
matched where `n` digits always fit in `T`, was built twice and measured: as a
loop, 408 instructions and 4.09 mispredictions; unrolled with a select per
digit, 422 and 3.85; against `rt::dec`'s 418 and 3.82. At fifteen to twenty
cycles a mispredict the three are the same, and the fold is not kept: it is a
second way to read a number, for nothing. `dec` breaks §8's run where it
stands, and the elements on either side of it still form their own.

*Superseded by §8c*: on today's runtime, with the digits written out and the
sign taken without a branch, the fold does pay.

## 8c. A bounded `dec<T>` is read in the indexed run

**Decision.** `dec<T>(digit{m,n})` is an element of §8's run when `n` digits
always fit in `T` - two for `u8`/`i8`, four for 16 bits, nine for 32, 18 for
`i64`, 19 for `u64`, 38 for 128 bits; `usize` and `isize` not, since the
target's width is not the macro's to know. The value is accumulated as the
digits are matched, one test per digit written out, and is what `str::parse`
gives. A wider bound, or `digit+`, keeps `rt::dec` and its overflow error. In
the same run a literal of one ASCII byte is compared as a byte, and an
optional one (`"-"?`) is taken without a branch on whether it is there.

What §8 says of a run holds: a mismatch anywhere runs the elements as
written, and the diagnosing pass never takes the run, so errors, their
offsets and their messages are unchanged. `tests/fixed_run_test.rs` holds the
1BRC tail `";" => "-"? dec<i32>(digit{1,2}) "." digit "x"` to the same rule
with every run broken, on every string of up to six characters, and over
bytes to the text grammar.

§8b's loop lost on mispredictions; what decides it now is the sign. Its test
as a branch mispredicted half the time (0.43 a row on 1BRC), taken without
one it does not, and the written-out digits cost less than the loop.

**Measured** (after §12a and §12b, below): 245.4 → **239.4** instructions per row,
mispredictions 1.58 → **1.08**. Across §12a, §12b and §8c: 273.4 → 239.4
(−12 %), 1.58 → 1.08. A hand-written variant that also took the `";"`
before the temperature and the `"\n"` after it into one run - across the
call of the `TENTHS` rule - came to 232.2. §8d decides it.

## 8d. A run reaches into a small rule of fixed shape it calls

**Decision.** Where a sequence calls a rule whose whole body is one run of
§8's elements - one alternative, no recursion, no rule call of its own, a
bounded width - the call is an element of the caller's run: the callee's
elements stand in its place, and its action runs on the values they bind, as
the call would have run it. `MEASUREMENT`'s `";" => TENTHS frame_end` is then
one run, from the `;` to the line's end.

**What a rule must keep, and keeps.** Two things are what a rule is for, and
neither depends on where its code is written:

1. *A published rule is callable on its own.* `pub rule TENTHS` keeps its own
   entry, generated as before; a caller taking its elements into a run does
   not remove or change it.
2. *A diagnosis names the rule.* A mismatch anywhere in the run runs the
   elements as written, the call of `TENTHS` included, and the diagnosing pass
   never takes the run (§8, 1 and 2): an error inside the temperature is
   reported in `TENTHS`, at the same offset and with the same message as
   before.

What is given up is the narrower claim §8 kept until here, that a rule's
generated code depends on nothing outside the rule: a change to `TENTHS` now
changes the code generated for a rule that calls it. That is the trade every
compiler makes when it inlines a small function, and it changes nothing a
grammar's author or a parse's caller can observe.

**Why only a rule of fixed shape.** It is the case §8 already knows how to
match by index, so the run stays a fixed number of byte tests with one
advance. A rule with an alternative, a repetition without a bound or a call of
its own is a parser, not a shape, and is called.

**As built** (`codegen/fixed.rs`). A rule is taken in when it is lexical, has
one alternative and no parameters, generics or span, every element of its body
is one of §8's (a `=>` included), and its action cannot leave early or see
what only its own function has: no `return`, no `?`, no macro, which might
hide either, no `_span`, no input. Any other rule is called, as before. The
action runs with the context as `_state`, as in its own function, and only
after the whole run matched - so a mismatch behind the call, when the
elements run as written, leaves nothing done twice. Two elements join a run
on the way: a `=>` between two elements, which matches nothing and which the
elements as written carry, and `frame_end` where the frame check resolved it
to a literal - the frame boundary, compared like any other (§8a).
`tests/fixed_run_test.rs` holds 1BRC's line `name:until(";" | frame_end) ";"
=> temp:T10 frame_end` to the same line calling a copy of `T10` that is no
run, on every string of up to six characters with and without the frame's
end after it: same value, same length consumed, same rendered error, and a
failure inside the temperature names `T10`. `T10` is still callable on its
own and agrees with its copy; a rule with an alternative, a call or an action
that may leave early is called (the generator's own tests).

**Measured** (1 M rows, callgrind, the setup of §8c): 239.3 → **232.1**
instructions per row, mispredictions 1.08 → **1.06**, the output byte for
byte the same - what the hand-written variant of §8c came to (232.2).

## 8e. A run reads its first bytes as an array

**Decision.** A run whose elements match at most `W` bytes together - every
element of §8 has a widest match, `W` at most 64 - is generated twice: where
`W` bytes are left, it matches over the first `W` of them as a `&[u8; W]`;
where fewer are, over the rest as a slice, as before. Each copy ends in the
run's advance.

**Why.** §8's indexed match tests the length before every byte it reads,
`b.get(at)`: 1BRC's line, `;` to the line's end, tested it seven times a row.
Over an array every index of the run is below `W`, which LLVM sees, so the
copy for a long rest has one length test, `first_chunk::<W>()`, and none
per byte. The advance inside the copy sees what the match compared - the byte
before the cut is the `\n` it just matched - and drops its own test of it;
after the two copies join, that is no longer known.

**What it costs.** The run's code twice. Past 64 bytes that grows more than
the tests it saves; such a run, or one with an element of no widest match,
is generated once, as before. Nothing observable changes: both copies are the
same match over the same bytes, and the short copy is the one §8 generated.

**As built** (`codegen/fixed.rs`, `Fixed::width`, `indexed`). A literal is
its length, a digit one, `digit{m,n}` and a bounded `dec` their `n`, a cut
none, a rule taken in (§8d) the sum of its elements.

**Measured** (1 M rows, callgrind, the setup of §8c, 16 units): optimized 199.9 →
**193.1** instructions per row, safe 202.9 → **196.1**, six conditional
branches a row fewer in each, the output byte for byte the same. The seven
length tests of the line were one compare and one jump each; one is left.

## 9. One search per input instead of one per frame — measured, rejected

**What was built.** `rt::par_fold_framed`: over a frame with a one-byte
boundary, the fold ran one `memchr_iter` over its input, and before each item
wrote the end of that item's frame into the context. An
`until(";" | frame_end)` inside the item (`rt::scan_to_any_framed`) then
searched only for `;`, only up to that end. The answer is the same as before:
the end is the first boundary at or after the item's start, the scan starts
inside the item at or before it, so the first boundary from the scan is that
one.

**What it measured** (instructions per row, 1 million rows, with §8 in place):

| variant | per row | mispredicted branches per row | one core, 8 M rows |
|---|---:|---:|---:|
| §8 alone | 608 | 4.21 | 0.427 s |
| one `memchr_iter`, then `memchr` for `;` up to the end | 706 | 5.81 | **0.499 s** |
| the same, `;` found by a byte loop | 673 | — | — |
| one `memchr_iter`, `;` found *backwards* by `memrchr` | 684 | — | — |
| one `memchr_iter`, `;` found backwards by a byte loop — what `tuned` does | 649 | 5.48 | 0.419 s |

**Why it loses.** A line here is about fifteen bytes. A `memchr2` over fifteen
bytes finds both needles in the first vector it loads, so the per-line search
being replaced was already cheap — about the cost of one step of the iterator
that replaces it. Splitting one two-needle search into a one-needle iterator
plus a one-needle search is two searches per line where there was one. One
pass over the input saves work only when it replaces many short searches with
one *and nothing searches again* — which is the next point.

**The backward walk changes the language.** `tuned` finds the separator by
walking back from the end of the line. That is the last `;` of the line;
`until(";" | frame_end)` means the first. On `a;b;1.0` the grammar fails (the
temperature cannot start at `b`), the backward walk accepts a station named
`a;b`. No analysis makes the two agree: whether a second `;` is there is
exactly the question the forward scan answers, and asking it costs the scan.
A grammar that *wants* the last separator would have to say so — a construct
of its own, such as an `until` that keeps the last occurrence within the
frame — and that is a language decision, not an optimisation. It is not made
here; at 649 against 608 there is nothing to make it for.

**And it would have broken §1's promise.** The framed scan only works because
the fold hands its items something through the context, so the parser of
`NAME` would behave differently depending on whether a framed fold called it.
The answer would have been the same, but "the generated parser of a rule does
not depend on frames anywhere in the grammar" would no longer have been true,
for nothing.

None of it is in the tree; the variants are reproducible from this section.

## 10. How it was measured, and what the numbers say

Nikaia's `examples/1brc.nika` built as a project at `user-parallelism = "no"`,
`opt-level = 3`, against this crate by path (a `[patch]` in the project's
`.cargo/config.toml`), on 1 million rows from Nikaia's
`benches/brc` generator (413 stations, about a quarter of the names non-ASCII).
Every binary's output was compared byte for byte with the hand-written naive
one before anything was counted. Instructions are callgrind's total divided by
the row count, startup included (0.55 M, under one per row); branch figures
are callgrind's `--branch-sim`. Times are best of 25, the variants interleaved,
pinned to one core (`taskset -c 2`), over 8 million rows on a 4-core box.
Unpinned, best of 5, the same binaries moved by up to ±10 % from one round to
the next, so a time is read here only where it differs by more than that.
The baseline in §8 and §9 is 676 per row, on an older Nikaia and with Cargo's
`dev` profile as Nikaia then inherited it - `debug-assertions` on, and with
them the standard library's precondition checks in every function inlined into
the program. §8a and §8b are measured on Nikaia 0.0.419, whose generated
profile turns them off (`incremental = false` and `optimization =
"remove-bounds-checks:aggressive,remove-overflow-checks:aggressive"` as well;
the last two change nothing in this program's Rust). A figure compares only
with figures taken under the same profile.

**Instructions are not the cost here.** Every variant runs about four and a
half mispredicted branches per row — the hash table and the name length the
CPU cannot guess — and at fifteen to twenty cycles each those decide the clock.
§8 removed 68 instructions per row that were cheap, predictable ones; the
clock did not move. The variant in §9 that added 98 instructions added time,
because it added a second data-dependent search per row, and with it 1.6
mispredictions. What would move the
clock now is fewer unpredictable branches per row, not fewer instructions.

## 11. A fold's step may change the accumulator in place

`fold(p, init, step)` and `par_fold(p, init, step, merge)` take a step that
takes the accumulator and hands it back, `|acc: Acc, item| -> Acc`. For an
accumulator that holds a table, that is a move in and a move out per item,
and the optimiser does not remove them: the step calls a method that takes
`&mut self`, so the accumulator has to be in memory, and it is copied between
the loop's slot and the step's on the way in and on the way out. On 1BRC that
was 7 of the fold's 11 instructions a row, and as many again in the step.

A step whose first parameter is written `&mut` - `|acc: &mut Acc, item| …`,
or `&mut _` where the type is inferred - now changes the accumulator in
place: the macro picks `rt::fold_in_place_recording` or
`rt::par_fold_in_place_recording` from the closure's syntax, and nothing
else changes. The loop is one macro in `rt.rs` with the one line that
differs, so the two forms cannot drift apart on progress, backtracking, the
item number of an error or the trail the replay reads.
`tests/fold_in_place_test.rs` runs both forms of a `par_fold` and of a
`fold` on every string of up to six characters, in the fast pass with its
replay and eagerly, and they agree on value, consumption and message.

Measured on Nikaia's 1BRC with the generated code built against this crate
by path, 1 M rows: 344.1 → 337.1 instructions a row, mispredictions the same
(1.58). What is left of the loop per item is 8 instructions: the loop, the
zero-progress guard, the call into the step and the item count. The
checkpoint that issue #22 suspected costs nothing on the success path - it is
the stream's position, held in a register until a failure needs it.

## 12. A cut of the text is made where it is needed, and seen to be safe

Every cut of the input as `&str` is checked for a character boundary - by
winnow's `next_slice`, by slicing, by `split_at` - and on 1BRC those checks
were about 34 instructions a row. At most of these cuts the byte at the cut
is ASCII, a separator or a digit, which is always a boundary; without
`unsafe` the checks go away only where nothing needs the cut, or where LLVM
can see that they hold (#23). Measured one at a time on Nikaia's 1BRC, 1 M
rows, output the same, mispredictions 1.58 throughout:

| step | instructions a row |
|---|---:|
| before | 337.1 |
| an element of an indexed run (§8) that nothing binds is matched and not sliced | 335.1 |
| `until(a | b)` without `line_ending` takes the hit as the end, instead of cutting twice for a `\r` it cannot have | 326.1 |
| the cut at a scan's hit is made after a compare of the hit's byte for ASCII, which is the boundary check LLVM then removes | **319.1** |

The compare is `rest.as_bytes().get(end).is_some_and(u8::is_ascii)`, with
`next_slice(end)` on both sides of the branch: the branch decides nothing,
it only puts the fact where the boundary check is folded. Measured and not
kept: the same compare in `rt::advance` after an indexed run, where the byte
after the run is not read yet (no change); and `dec<T>(digit{m,n})` matched
in the indexed run and read with `FromStr` from there, the variant §8b had
not tried (385.9 and 2.07 mispredictions - the number's own checks inlined
into the run, and the digit loop predicted worse than the repetition). What
is left of the checks is about 15 instructions a row, most of it in
`rt::advance` and `dec`'s `take`. `tests/scan_cut_test.rs` holds the scans
with up to three alternatives to the position-by-position path on every
string of up to six characters, `\r\n` and a multi-byte character included.

## 12a. Where the boundary is known, the cut is not checked

**Decision.** The cuts §12 could not remove without `unsafe` are made
unchecked where UTF-8 itself says they are boundaries: the position just
before an ASCII byte, the one just after it, and the end of the text. In
`rt`: `rest()` (the end of the input); `lit_byte` and `digit` (one byte on,
after the byte compared is ASCII); the cut at a scan's hit (the first byte of
a `&str` needle, the `\r` before a `\n`, or the end); `advance` after an
indexed run when the byte before the cut is ASCII, which the run's last
compare has just shown and LLVM sees; and `rt::ascii_at`, the text of a
one-byte literal the run binds. Every `unsafe` sits in one small helper -
`take_on_boundary` in `rt`, `take_in_bounds` in `rt::bytes` - with a
`debug_assert!` of the boundary, and each caller says in a `// SAFETY:`
comment which of the three facts it relies on. Over bytes (ADR 25) the same
helpers drop the bounds check where the length is known, and there is no
boundary to keep.

**The generated code stays free of `unsafe`.** Every helper it calls is safe
for any argument: `advance` and `ascii_at` test the byte they rely on and
take the checked cut when it is not ASCII; `lit_byte` checks that its byte is
ASCII. A crate that writes `#![forbid(unsafe_code)]` - Nikaia's `std` does,
and uses `grammar!` - still compiles; an `unsafe` block in the expansion
would not.

**Measured** with §12b and §8c, cumulative: Nikaia's 1BRC program as its
compiler writes it (`grammar!` unexpanded), built against this crate with a
Cargo `[patch]` and Nikaia's profile (`opt-level = 3`, overflow checks on,
no debug assertions), callgrind over 1 M rows, the output the same byte for
byte: 273.4 → **266.9** instructions per row, mispredictions 1.58 → 1.58.

## 12b. A scan for single bytes keeps its searcher

**Decision.** A scan whose needles are all one byte - two or three of them,
`line_ending` counting as `\n` - is `rt::scan_to_bytes` with a `static`
searcher the generated code declares at that scan site:
`rt::FindBytes2` / `rt::FindBytes3`, which build memchr's AVX2 searcher on
first use and keep it in a `OnceLock`. Without AVX2, and on targets other than
x86-64, they call `memchr2` / `memchr3`. Everything else - one needle, a
needle of more than one byte - is `scan_to_any` as before.

`memchr2`, behind winnow's tuple `find_slice`, checks the CPU and builds its
searcher on every call; for a field of a dozen bytes that is a large part of
the scan. Measured and not kept: memchr's portable searcher built per call,
and a plain byte loop - both cost more than `memchr2`.

**Measured** (after §12a): 266.9 → **245.4** instructions per row,
mispredictions 1.58 → 1.58.

## 12c. A run of fields is one scan

**Decision.** In a lexical rule, a run of `n >= 2` repetitions of
`until(S) l` - `S` the two or three single bytes of §12b, `l` a literal of one
byte that is in `S`, the until's value unused - is one call of `rt::fields`
(`rt::bytes::fields` over bytes). The until may be written inline or be a
call of a plain rule whose one alternative is that until, with an empty
action and no label, parameters, span or attribute; a `frame_end` in such a
rule is resolved as the rule's own code resolves it. The units of a run
need not be written alike: they must stop at the same bytes (`line_ending`
counts as `\n`) and end in the same separator. That is what makes them
interchangeable to the scan - a field it consumed ends at the separator and
holds none of the stops, however it was written, and a `\r` before the
separator is no line ending. `rt::fields` asks the static
searcher for `FindBytes::fields`, which counts the separators `l` up to `n`
and stops at any other byte of `S`, or at the end, and answers how many fields
it consumed. On x86-64 it takes the hits of 16 bytes at a time from one SSE2
compare and walks their bits, handing a chunk without a hit to the searcher;
elsewhere it searches once per field.

When the scan holds fewer than `n` fields, the rest of the run - from the
start of the field it stopped in - is parsed as written: in a loop where the
units are written alike, unit by unit where they are not. The fused run
therefore fails where and how the unfused one does, with the same error,
since past the scan it *is* the unfused run. A run inside a fixed-shape
sequence (§8) is fused before the indexed match takes the rest; a sequence
parser whose run is discarded and unbound fuses it the same way.

In a stream (ADR 27 §3) the scan is one `rt::edge` for the whole run.
Every field the scan consumed lies before where the run, or its unfused rest,
ends, so whatever that field's own edge would have noted is noted by the
run's: a success within `k` bytes of the end touches, and a scan that reached
the end of the window holds fewer than `n` fields, so the unfused rest parses
the last field with its own edges. The fused edge can touch where the unfused
ones would not - a run that ends with fewer than `k` bytes left but whose last
field alone would not have touched - which only costs a refill, never a
result.

**Measured** on Nikaia's VCF classifier over 140.5 MB of the GIAB HG002 VCF
(199,770 records, a `#[stream]` grammar whose record starts with seven tab
fields): 176.3 → **158.0** million instructions, 882.5 → **791.0** a record;
simulated mispredictions 474,009 → 615,506. Measured and not kept: one search
per field (`fields_by` on x86-64, 160.9 million, 639,141 mispredictions), and
32-byte windows that separate the separators from the other bytes with a
second mask and count them with `popcnt` (167.1 million, 473,933
mispredictions: back to the old mispredictions, but half the saving).

## Consequences

- A grammar that says `#[frame]` either compiles and can be cut soundly, or
  names the construct that stops it and what to write instead — for every
  construct the grammar itself contains. Where it reaches opaque Rust (§6),
  the guarantee is the author's, not the checker's.
- A rule that only lookahead (`peek(…)`, `not(…)`) reaches is not checked for
  the boundary: it consumes nothing, so it cannot carry the parser past one.
  The walk that resolves `frame_end` still follows lookahead, because
  `peek(frame_end)` names the boundary as much as consuming it does.
- The generated parser of a rule does not depend on frames anywhere in the
  grammar. §9 was rejected partly for that.
- `until(…)` accepts an alternation as its terminator, and one with up to
  three fixed alternatives (`until(";" | frame_end)`, `until("," | line_ending)`)
  is scanned in one pass; more than three take the position-by-position path.
- `frame_end` is a reserved built-in name.
- The `rayon` feature is the only optional dependency frames add, and nothing
  in the generated code changes when it is on.
- The syntax has room for the formats in §5 without a breaking change.
- A fixed-width field in a lexical rule costs one comparison per byte and one
  advance in the fast pass (§8). A grammar that wants that has nothing to
  write: `digit{1,2}` already says it.
- A separator of one byte costs a compare and a step in the fast pass (§8a),
  and a fixed-width number is `dec<T>(digit{m,n})` (§8b), with no new syntax.
- What is left between the grammar and `tuned` on this workload - 390 against
  307 instructions per row - is the rest of the parser (about 134 against 50:
  `str` slicing with its boundary checks, the fold loop, the stream), the UTF-8
  check `tuned` does not make (35), and the mispredictions of the hash of a
  `&str` key. Nikaia's `benches/brc/README.md` has the breakdown. A "last
  separator in the frame" construct is the one idea here that would change
  what is parsed; it is open, and needs a case that is not this one.
