//! The first-byte guard on calls with values, rules with parameters, and
//! elements that match nothing (`empty`, a `here`): an alternative that
//! cannot begin with the next byte is not entered, and one that can - or
//! that may match nothing - still parses.
//!
//! What is counted is how often a guard `if(…)` at an alternative's start
//! runs: it runs only where the alternative was entered.

use std::cell::Cell;
use winnow_grammar::grammar;
use winnow_grammar::testing::WinnowTestExt;

thread_local! {
    static ENTERED: Cell<usize> = const { Cell::new(0) };
}

/// Notes that an alternative was entered; always true.
fn enter() -> bool {
    ENTERED.with(|c| c.set(c.get() + 1));
    true
}

/// How often `enter` ran since the last call.
fn entered() -> usize {
    ENTERED.with(|c| c.replace(0))
}

grammar! {
    grammar Values {
        // The probe of Nikaia #3232: a call with an argument, of a rule with a
        // parameter.
        pub probe -> i64 = b:BrP(n = 7) -> { b } | "a" -> { 0 }
        BrP(n: i64) -> i64 = if(enter()) "[" -> { n }

        // A rule with a parameter and two alternatives, the parameter in a
        // guard of one of them. The count is taken at the call: `Val`'s own
        // alternatives have guards of their own.
        pub item -> i64 = if(enter()) v:Val(lim = 2) -> { v } | w:ident -> { let _ = w; -1 }
        Val(lim: i64) -> i64 =
            if(lim > 0) "(" n:i64 ")" -> { n + lim }
          | "#" -> { lim }
    }
}

#[test]
fn a_call_with_values_is_not_entered_at_a_byte_it_cannot_begin_with() {
    entered();
    Values::parse_probe().parse_test("a").assert_success_is(0);
    assert_eq!(entered(), 0, "`BrP` was entered at `a`");
    Values::parse_probe().parse_test("[").assert_success_is(7);
    assert_eq!(entered(), 1);
}

#[test]
fn a_rule_with_parameters_begins_with_its_own_patterns() {
    entered();
    Values::parse_item().parse_test("x").assert_success_is(-1);
    assert_eq!(entered(), 0, "`Val` was entered at `x`");
    Values::parse_item().parse_test("(3)").assert_success_is(5);
    Values::parse_item().parse_test("#").assert_success_is(2);
    assert_eq!(entered(), 2);
}

grammar! {
    grammar Here {
        // Nikaia's `here`: a syntactic rule that matches nothing and gives
        // the position, called first.
        pub top -> (usize, char) =
            a:here if(enter()) "[" -> { (a, '[') }
          | a:here "x" -> { (a, 'x') }
          | empty if(enter()) "{" -> { (0, '{') }
          | "y" -> { (0, 'y') }
        here -> usize = empty @ at -> { at.start }
    }
}

#[test]
fn what_matches_nothing_leaves_the_choice_to_what_follows() {
    entered();
    Here::parse_top()
        .parse_test("  x")
        .assert_success_is((2, 'x'));
    Here::parse_top()
        .parse_test("y")
        .assert_success_is((0, 'y'));
    assert_eq!(
        entered(),
        0,
        "an alternative led by `here` or `empty` was entered"
    );
    Here::parse_top()
        .parse_test(" [")
        .assert_success_is((1, '['));
    Here::parse_top()
        .parse_test("{")
        .assert_success_is((0, '{'));
    assert_eq!(entered(), 2);
}

grammar! {
    grammar LexicalHere {
        // As Nikaia writes its YAML grammar: no whitespace, lexical rules,
        // and the syntactic `here` called first in them. Its skip is of the
        // grammar's own `WS`, which consumes nothing.
        rule WS = "" -> { }
        pub TOP -> (usize, char) =
            a:here if(enter()) "[" -> { (a, '[') }
          | a:here "x" -> { (a, 'x') }
        here -> usize = empty @ at -> { at.start }
    }
}

#[test]
fn a_syntactic_here_in_a_lexical_rule_is_passed_over() {
    entered();
    LexicalHere::parse_TOP()
        .parse_test("x")
        .assert_success_is((0, 'x'));
    assert_eq!(entered(), 0, "`a:here \"[\"` was entered at `x`");
    LexicalHere::parse_TOP()
        .parse_test("[")
        .assert_success_is((0, '['));
    assert_eq!(entered(), 1);
    LexicalHere::parse_TOP().parse_test(" x").assert_failure();
}

grammar! {
    grammar Bound {
        // A repetition whose count is a parameter may match nothing: with
        // `n = 0`, `Run` matches the empty input and `Then` begins at `b`.
        pub run(n: usize) -> usize = c:Run(n = n) -> { c } | "q" -> { 99 }
        Run(n: usize) -> usize = "a"{n} -> { n }
        pub then(n: usize) -> usize = c:Then(n = n) -> { c } | "q" -> { 99 }
        Then(n: usize) -> usize = "a"{n} "b" -> { n }
    }
}

#[test]
fn a_repetition_counted_by_a_parameter_may_match_nothing() {
    Bound::parse_run(0).parse_test("").assert_success_is(0);
    Bound::parse_run(2).parse_test("aa").assert_success_is(2);
    Bound::parse_run(2).parse_test("q").assert_success_is(99);
    Bound::parse_then(0).parse_test("b").assert_success_is(0);
    Bound::parse_then(1).parse_test("ab").assert_success_is(1);
    Bound::parse_then(1).parse_test("q").assert_success_is(99);
}
