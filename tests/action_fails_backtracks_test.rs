//! If an action returns an error, the parser backtracks and tries the next
//! alternative. The shadowing check must therefore not reject an alternative
//! that follows one whose action can fail, even when both patterns are equal.

use winnow_grammar::grammar;
use winnow_grammar::testing::WinnowTestExt;

grammar! {
    grammar Small {
        pub small -> &'a str =
            d:digit1 -> {
                if d.len() > 1 {
                    return Err(::winnow::error::ErrMode::Backtrack(
                        <__WgEr as ::winnow_grammar::error::Diagnostics>::external(input, "more than one digit"),
                    ));
                }
                "one digit"
            }
          | _d:digit1 -> { "several digits" }
    }
}

#[test]
fn the_first_alternative_matches_when_its_action_succeeds() {
    Small::parse_small()
        .parse_test("7")
        .assert_success_is("one digit");
}

#[test]
fn the_second_alternative_matches_when_the_first_action_fails() {
    Small::parse_small()
        .parse_test("42")
        .assert_success_is("several digits");
}
