//! A choice whose value nobody reads may have alternatives of different
//! shapes: a literal beside a literal followed by `not(..)`.

use winnow_grammar::grammar;
use winnow_grammar::testing::WinnowTestExt;

grammar! {
    grammar Unread {
        // Inside `?` in a sequence, unbound.
        pub opt -> i64 = ("," | ":" not("x"))? "a" -> { 1 }
        // Inside `not(..)`.
        pub neg -> i64 = "b" not(("," | ":" not("x"))) -> { 2 }
    }
}

#[test]
fn an_unread_choice_of_different_shapes_builds_and_parses() {
    Unread::parse_opt().parse_test("a").assert_success_is(1);
    Unread::parse_opt().parse_test(",a").assert_success_is(1);
    Unread::parse_opt().parse_test(":a").assert_success_is(1);
    Unread::parse_neg().parse_test("b").assert_success_is(2);
    Unread::parse_neg()
        .parse_test("b,")
        .assert_failure_contains("");
}
