//! `dec<T>(p)` says why the text it matched is no `T` (Nikaia #1216): the
//! digit its run looked for one character further is not the error.

use winnow_grammar::grammar;
use winnow_grammar::testing::WinnowTestExt;

grammar! {
    grammar Numbers {
        pub one -> i64 = n:dec<i64>(digit+) -> { n }
        pub ONE -> u8 = n:dec<u8>(digit+) -> { n }
        pub many -> Vec<u8> = xs:BYTE* eof -> { xs }
        BYTE -> u8 = n:dec<u8>(digit+) -> { n }
        pub spaced_run -> Vec<i64> = xs:dec<i64>(digit+)* eof -> { xs }
        pub rest -> (usize, &'a str) = xs:dec<i64>(digit+)* r:text(any*) -> { (xs.len(), r) }
        pub after -> u8 = "a" n:BYTE "." -> { n }
    }
}

grammar! {
    grammar ByteNumbers {
        input bytes;
        pub ONE -> u8 = n:dec<u8>(digit+) -> { n }
    }
}

fn bytes(src: &[u8]) -> String {
    use winnow::Parser;
    let mut input = winnow_grammar::rt::InputOf {
        input: winnow::stream::LocatingSlice::new(src),
        state: winnow_grammar::ParseContext::<()>::default(),
    };
    ByteNumbers::parse_ONE()
        .parse_next(&mut input)
        .unwrap_err()
        .to_string()
}

const BIG: &str = "number too large to fit in target type";

#[test]
fn an_overflow_is_the_message() {
    let e = Numbers::parse_one()
        .parse_test("99999999999999999999999")
        .assert_failure();
    assert!(e.contains(BIG), "{e}");
    assert!(e.contains("column 1"), "{e}");
    let e = Numbers::parse_ONE().parse_test("300").assert_failure();
    assert!(e.contains(BIG), "{e}");
    let e = bytes(b"300");
    assert!(e.contains(BIG), "{e}");
}

#[test]
fn an_overflow_ends_a_repetition_and_says_so() {
    let e = Numbers::parse_many().parse_test("1 300 2").assert_failure();
    assert!(e.contains(BIG), "{e}");
    assert!(e.contains("column 3"), "{e}");
}

#[test]
fn a_run_with_blanks_in_it_is_no_number() {
    // In a syntactic rule the run `digit+` takes the blank, and `1 2` is no
    // `i64`: the repetition ends before it.
    Numbers::parse_rest()
        .parse_test("1 2")
        .assert_success_is((0, "1 2"));
    let e = Numbers::parse_spaced_run()
        .parse_test("1 2")
        .assert_failure();
    assert!(e.contains("invalid digit found in string"), "{e}");
}

#[test]
fn a_number_that_reads_changes_no_message() {
    let e = Numbers::parse_after().parse_test("a12x").assert_failure();
    assert!(e.contains("`.`"), "{e}");
}
