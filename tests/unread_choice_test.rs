//! A choice whose value nobody reads may have alternatives of different
//! shapes: a literal beside a literal followed by `not(..)`. Every place
//! that never reads what it matched builds such a choice.

use winnow_grammar::grammar;
use winnow_grammar::testing::WinnowTestExt;

grammar! {
    grammar Unread {
        // Inside `?` in a sequence, unbound.
        pub opt -> i64 = ("," | ":" not("x"))? "a" -> { 1 }
        // Inside `not(..)`.
        pub neg -> i64 = "b" not(("," | ":" not("x"))) -> { 2 }
        // Inside an unbound `peek(..)`.
        pub pk -> char = peek(("," | ":" not("x"))) c:any -> { c }
        // As the terminator of `until(..)`.
        pub un -> &'a str = s:until("," | ":" not("x")) ","? -> { s }
        // Inside `count(..)`: only the matches are counted.
        pub ct -> usize = n:count(("," | ":" not("x"))) -> { n }
        // In the sequence of an unbound group under `*`.
        pub rep -> i64 = ("q" ("," | ":" not("x"))?)* "a" -> { 5 }
        // Inside `paren(..)`, unbound.
        pub par -> i64 = paren(("," | ":" not("x"))) "a" -> { 6 }
        // As the synchronization point of `recover(..)`.
        pub rc -> i64 = r:recover("a", ("," | ":" not("x"))) -> { r.map_or(0, |_| 7) }
        // A label in a discarded sequence is still read by its guard.
        pub grd -> i64 = (n:usize if(n < 10) ("," | ":" not("x")))* "a" -> { 8 }
    }
}

#[test]
fn an_unread_choice_of_different_shapes_builds_and_parses() {
    Unread::parse_opt().parse_test("a").assert_success_is(1);
    Unread::parse_opt().parse_test(",a").assert_success_is(1);
    Unread::parse_opt().parse_test(":a").assert_success_is(1);
    Unread::parse_opt()
        .parse_test(":xa")
        .assert_failure_contains("");

    Unread::parse_neg().parse_test("b").assert_success_is(2);
    Unread::parse_neg()
        .parse_test("b:x")
        .assert_failure_contains("");
    Unread::parse_neg()
        .parse_test("b,")
        .assert_failure_contains("");
    Unread::parse_neg()
        .parse_test("b:")
        .assert_failure_contains("");
}

#[test]
fn lookahead_terminator_and_count_build_and_parse() {
    Unread::parse_pk().parse_test(",").assert_success_is(',');
    Unread::parse_pk().parse_test(":").assert_success_is(':');
    Unread::parse_pk()
        .parse_test(":x")
        .assert_failure_contains("");

    Unread::parse_un()
        .parse_test("ab:xc,")
        .assert_success_is("ab:xc");
    Unread::parse_un()
        .parse_test("ab:xc")
        .assert_success_is("ab:xc");

    Unread::parse_ct().parse_test(",:,").assert_success_is(3);
    Unread::parse_ct().parse_test("").assert_success_is(0);
    Unread::parse_ct()
        .parse_test(",:x")
        .assert_failure_contains("");
}

#[test]
fn nested_sequences_and_recovery_build_and_parse() {
    Unread::parse_rep()
        .parse_test("q,q:qa")
        .assert_success_is(5);
    Unread::parse_rep()
        .parse_test("q:xa")
        .assert_failure_contains("");

    Unread::parse_par().parse_test("(:)a").assert_success_is(6);
    Unread::parse_par()
        .parse_test("(:x)a")
        .assert_failure_contains("");

    Unread::parse_rc().parse_test("a").assert_success_is(7);

    Unread::parse_grd().parse_test("1,2:a").assert_success_is(8);
    Unread::parse_grd()
        .parse_test("12,a")
        .assert_failure_contains("");
}
