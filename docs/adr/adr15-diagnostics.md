# ADR 15: The Error Message Contract

**Status:** Accepted. **Date:** 2026-09-01.
**Tests:** `tests/diagnostics.rs`, one test per point. Where the two disagree, this ADR wins.

## Context

winnow-grammar is meant to be the front end for transpilers to Rust. There the
error message *is* the product: whoever translates a foreign language gets
errors in *that* language and has to understand them without knowing the
grammar.

Until now the error type came from winnow (`ContextError`). Measured on
`fn f(a: );` with `ty = ident | "&" ident`:

```
invalid ty
expected `&`
```

Four structural gaps: `ContextError::or` simply returns the *later* error, so
the last alternative (`&`) won and `ident` vanished; only one label (the
innermost), no rule stack; no view past a successful backtrack (`x?` and `x*`
threw their reason away); and what was actually found was never named.
Variant labels (`# "…"`) were parsed and then ignored by the code generator.

syn-grammar has an engine for this (ADR 13 there). It was **easier** to build
here: in text, progress is a byte offset that `LocatingSlice` provides for
free — the cursor trick is not needed.

## Decision

A dedicated error type, `winnow_grammar::ParseError`, with `offset`,
`expected`, `message`, `found`, `rule_stack` and `priority`. It implements
winnow's `ParserError`, so `alt` passes it through `or` — and `or` **is** the
selection:

1. **Progress**: the error with the larger offset wins — even against a
   `fail(..)` that stood earlier.
2. **Priority** at the same position: `fail` (50) > aggregation (20) >
   label (10) > default (0). Exception: a plain expectation (default, no
   message) *joins* an aggregate instead of losing to it — an aggregate is
   just plain expectations merged here, so the result must not depend on
   which two alternatives `alt` merged first.
3. **Aggregation** on a tie: the expectations are merged.

The suffix loop of a left-recursive rule backtracks out of a suffix it could
not finish (`2 +`). Like a discarded alternative, that error is recorded when
the suffix had begun, otherwise only "expected end of input" would be left.

What `alt` never sees — errors that `x?` and `x*` discard on a *successful*
backtrack — is remembered in `ParseContext::furthest`; `rt::finish` weighs
it against the returned error at the end. A remembered error gets its outer
rules from the **live** rule stack (`ParseContext::rules`), because it never
travels the return path where rules are normally collected.

**A cut decides, progress does not** (Nikaia #1413). `p => q`: once `p`
matched, a failure in `q` is the error, even where something recorded while
`p` ran got farther - it names an alternative the cut ruled out. The cut
(`rt::commit`) moves `furthest` onto `ParseContext::cut_stash`, one entry per
cut (`None` where nothing was recorded); `rt::finish` weighs a `Cut` against
`furthest` alone (`best_after_cut`) and a `Backtrack` against both (`best`).
A sequence with a cut is a scope (`rt::cut_scope`, or `cut_begin`/`cut_end`
around its statements): when it matches, its entries go back into `furthest`,
because a failure after it backtracked past the commitment and nothing
decided it. A scope left by a `Cut` keeps them aside - the parse ends there,
or a `recover` catches it (Nikaia #1216) and closes the scopes its body left
open (`cut_end`). It catches the cut of a `=>` only; a byte that is not UTF-8
and an action's own `Cut` pass. The first notes on the context that it is one
(`ParseContext::cut_by`), where it is found. For the second the generator
looks whether an action the `recover` reaches may leave its rule early - a
`return`, a `?`, a macro that may hide one (`winnow_grammar_model::recover`).
If none does, every other cut is a `=>`'s, and the elements stay `cut_err`
(`rt::recover_cut`). Only if one does are the rules the `recover` reaches
generated with `rt::cut`, which notes that it made the cut
(`rt::recover_noted`): the note is on the failing path, and cost the matching
one 9 to 15 instructions a statement all the same.
Nothing else leaves a scope after its cut: every element after it is
`rt::cut` or `cut_err`, and so is the trivia skipped between them (`rt::skip_trivia_cut`) -
before, a `WS` that could fail let a backtrack out there, and an alternative
after the committed one was tried.

**An item a `recover` skipped can say why** (Nikaia #5074). The fast pass has
no error, and a parse that recovers succeeds, so no replay follows. With a
third argument `recover` diagnoses the item on its own
(`rt::recover_with`): once `sync` is found, the body runs again from its start
over `ParseError`, and `best` picks among what came out and what was recorded
on the way. The records and the rule stack of the parse around it are set
aside meanwhile, in the diagnosing pass too: the fast pass could not know
them, and the closure gets the same error in every mode. That is why the error
names no rule outside the one that writes the `recover`. The second run comes
only for an item that failed, so nothing is snapshot for it: a user state is
as the first run left it.

The error carries its excerpt. In memory the lines are counted from the last
failed item on; a stream's step does not see what lies before its window, so
the stream hands it a `Place` (the lines before it, and the beginning of its
first line). It works that out only when an item asks: the item is given up,
and parsed again in the next window over the same bytes.

**An action's refusal decides, progress does not** (Nikaia #2624). An action
that returns `ErrMode::Cut` ends the parse over what its alternative matched: a
list of members without a required one, say. The parts that matched may have
recorded a failure farther on - a repetition's last try, a guard that read one
character past the end - and it is no reason the parse failed. The action
builds its error with `Diagnostics::refusal` (or `ParseError::decided`, when it
sets the offset itself); `merge` prefers a `decided` error before it looks at
progress, so the parse in memory and the stream, whose earlier steps' records
sit outside the context, answer alike. An error made with `external` ranks as
before.

**What a cut costs.** Callgrind, instructions per statement `let vN = N;`
over 200 000 of them, the input's construction subtracted
(`scripts/profile-cut.sh`, `examples/cut_profile.rs`). The grammar has a
`#[stream]` rule, so its parsers carry edge tracking (ADR 27) in memory too.

| | before cuts decided (`main`) | first cut (PR #27) | now |
|---|---|---|---|
| rule's own sequence, no cut | 750 | 750 | 750 |
| … with a cut after `let` | 760 | 788 | 793 |
| inside a repetition, no cut | 762 | 762 | 762 |
| … with a cut | 762 | 789 | 799 |
| `#[stream]` reader, no cut | 816 | 849 | 816 |
| … with a cut after `[` and in each item | 826 | 887 | 859 |

A grammar without a cut pays nothing. A cut costs ~35 instructions where it
cost ~10: the push of `rt::commit`, the pop of `rt::cut_end` and the skip
after it. Two things on the way there were measured and fixed: `cut_end`
draining with `drain(..).flatten()`, out of line, cost 61 instructions a cut -
it now pops, inlined, and merges out of line only when something was
recorded; and the first cut cost *every* stream ~32 instructions a row, cut
or not - the stash's handling in the loop over the items (ADR 27, *Cuts
across steps*). Wall time (`benches/cut.rs`) moved within the noise of the
shared 4-core machine it was taken on, ±10 % between runs of the same build.
The stream keeps the same books across its steps (ADR 27, *Errors*).

That table is of a grammar with a `#[stream]` rule. One without keeps the
books in the diagnosing pass alone (`rt::recorded_commit`): the fast pass
records nothing, so there is nothing to set aside, and that a cut is open is
the question of a stream whose step ends. It took 20 to 26 instructions a
statement off `recover(stmt, ";")*` over a statement with a cut
(`examples/recover_profile.rs`).

The error is boxed (`ParseError(Box<ErrorCore>)`, fields reachable through `Deref`):
every closure level of a generated parser holds a `Result<_, ErrMode<ParseError>>`
on the stack, and with the payload inline (about 130 bytes instead of 32) a rule
nested 500 deep overflowed the stack in a debug build.

## The contract

| # | Promise | Example |
|---|---|---|
| 1 | Alternatives failing at the same position are merged, and what was found is named | ``expected one of: `&`, identifier; found unexpected token `)` `` |
| 2 | Position as line and column, 1-based | `at line 2, column 8` |
| 3 | Rule stack, innermost first — also for remembered errors | `in ty / in arg / in item 1 / in decl` |
| 4 | End of input is called by name | ``unexpected end of input, expected `;` `` |
| 5 | Trailing input reports the reason, not just "expected end of input" | ``expected `;`; found unexpected token `extra` `` |
| 6 | A labelled alternative (`# "…"`) contributes its name at its boundary | `expected one of: number, string` |
| 7 | … but only without progress; otherwise its own message stays | ``expected `"` `` |
| 8 | `fail("…")` wins at the same position | `custom failure here` |
| 9 | Progress beats `fail` | ``expected `b` `` instead of the `fail` text |
| 10 | List items carry their index - also where a cut inside the item failed, one frame per repetition it leaves | `in item 2` |
| 11 | `Display` without position, `render(source)` with it | winnow's `Parser::parse` prints the position itself |
| 12 | The error is a value with fields | `e.expected`, `e.found`, `e.rule_stack`, `e.offset` |
| 13 | `render(source)` prints the line under the message, with a caret under what was found | `   3 \|     temp: f64,` / `           ^^^^` |
| 14 | After a cut, its failure is the error; what was recorded before the cut does not compete with it | `a declared handle`, not the farther ``expected `x` `` |
| 15 | An action's `refusal`, returned as a cut, is the error; nothing recorded before it competes | ``the field `b` is missing``, not the farther ``expected `x` `` |

Built-ins get an expectation (`identifier`, `integer literal`, …) because
winnow's primitives only report the position.

## Consequences

* **Breaking:** `parse_<rule>()` returns `winnow_grammar::ParseError` instead
  of `ContextError`. The message text changes: `invalid X` becomes
  ``expected …; found unexpected token `…` `` plus `in X` lines. Hand-written
  parsers plugged into a grammar must return `ErrMode<ParseError>`;
  `ParseError` implements `FromExternalError` for `parse_to()` and
  `AddContext<StrContext>`, so winnow combinators keep working unchanged.
* `ParseContext` has two new fields (`furthest`, `rules`). Code that builds it
  through `Default` is unaffected.
* Still missing compared to syn-grammar: `until` has no expectation. That is
  an addition, not a rebuild.
