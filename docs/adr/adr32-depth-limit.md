# ADR 32: A limit on how deep a parse nests

**Status:** proposed (Nikaia #4794)

## Context

A rule that reaches itself recurses with its input. Nothing bounds that: an
input of a few hundred thousand brackets overflows the stack, and the process
is gone, with no error for the caller to handle. A caller that reads what
somebody else wrote needs a limit of its own choice. A parse that sets none
must not pay for it.

## Decision

* **The choice is the entry's, by its type.** `#[depth]` on a rule generates
  every entry point a second time, with the suffix `_depth` and the limit as a
  parameter. These entries run the rules over `Nested<E>` instead of `E`, whose
  constant `Diagnostics::COUNTS` is `true`. The rules are generic over their
  error type (ADR 17), so the count is in the copies those entries instantiate
  and in no other. A grammar without `#[depth]` generates what it did.
* **The rules that count** are those that reach themselves
  (`frame::nesting_rules`), all of them against one count: a cycle of `expr`,
  `term` and `factor` is three levels a parenthesis. The leading call of a
  left-recursive alternative is a loop and says nothing.
* **A level is given back when its rule is left**, whatever the result. All
  exits of a rule's body pass one place.
* **A rule only tried is not a level.** The first level past the limit is let
  in; it is an error when it matches, or when a further level begins past where
  it began. The fast pass passes over an alternative by its first byte and the
  diagnosing pass tries it, so an error at the mere attempt would make the
  answer depend on `Diagnose`. The calls stay bounded: without reading, only
  the rules of a cycle follow one another.
* **The error is a refusal and a cut**, at the first token of the level past
  the limit. No alternative goes on past it, and `recover(…)` hands it on: an
  input that nests too deep would otherwise be read as another one.
* **The count lies in `ParseContext::drops`**, the box only some parses have,
  so that the context of the others does not grow.

## Consequences

* A grammar with `#[depth]` that uses both kinds of entry has its rules
  compiled twice.
* The limit is a number of rules, not of brackets: how much stack a level takes
  is the grammar's, and so is the number that is safe.
* A stream counts from each of its steps, a piece of a `par_fold` from its
  start. A rule on the stream's path is not a level there.
