//! A character loop whose terminator is an ASCII class, `(not(digit) any)+`,
//! and a run of a one-character class built-in, `digit+`, are scanned a word
//! at a time (`AsciiClass::run_not`, `AsciiClass::run`).
//!
//! What the scan must not change: the text matched, where it stops (at the
//! start, at the end, past a word, inside multi-byte text), what `+` demands,
//! the expectation of an empty `digit+`, and the result over bytes.

use winnow::stream::LocatingSlice;
use winnow::Parser;
use winnow_grammar::grammar;
use winnow_grammar::testing::WinnowTestExt;
use winnow_grammar::{ParseBytes, ParseContext, ParseError};

grammar! {
    grammar Split {
        // Text and digit runs, in turn, to the end.
        pub PIECES -> Vec<String> = ps:PIECE* eof -> { ps }
        PIECE -> String =
            t:text(digit+) -> { format!("[{t}]") }
          | t:text((not(digit) any)+) -> { t.to_string() }

        // The same terminator as one lookahead over a group, and as `digit1`.
        pub GROUPED -> String = s:text((not((digit)) any)*) t:until(eof) -> { format!("{s}|{t}") }
        pub BY_RUN -> String = s:text((not(digit1) any)*) t:until(eof) -> { format!("{s}|{t}") }

        // `until` takes the same scan.
        pub UNTIL -> String = s:until(hex_digit) t:until(eof) -> { format!("{s}|{t}") }

        // A class with a literal beside it is no scan set: still a loop.
        pub MIXED -> String = s:text((not(digit) not(";") any)*) t:until(eof) -> { format!("{s}|{t}") }

        // Discarded, both forms still consume.
        pub SKIP -> u32 = (not(digit) any)* digit+ "." n:u32 -> { n }

        // `hex_digit+`, and `digit+` read as a number.
        pub HEX -> String = h:text(hex_digit+) t:until(eof) -> { format!("{h}|{t}") }
        pub NUM -> u64 = n:dec<u64>(digit+) -> { n }
        pub STAR -> String = d:text(digit*) t:until(eof) -> { format!("{d}|{t}") }
    }
}

grammar! {
    grammar SplitBytes {
        input bytes;
        pub PIECES -> Vec<String> = ps:PIECE* eof -> { ps }
        PIECE -> String =
            t:text(digit+) -> { format!("[{t}]") }
          | t:text((not(digit) any)+) -> { t.to_string() }
    }
}

fn split(s: &str) -> Vec<String> {
    match Split::parse_PIECES().parse_test(s).inner {
        Ok(v) => v,
        Err(e) => panic!("{s:?}: {e}"),
    }
}

fn split_bytes(input: &[u8]) -> Result<Vec<String>, String> {
    let mut stream = ParseBytes {
        input: LocatingSlice::new(input),
        state: ParseContext::<()>::default(),
    };
    let r: Result<Vec<String>, ParseError> = SplitBytes::parse_PIECES().parse_next(&mut stream);
    r.map_err(|e| e.render(input))
}

#[test]
fn splits_at_the_digit_runs() {
    let line = "Dec  7 12:00:00 host from 139.139.149.231 port 42039";
    let want: Vec<String> = vec![
        "Dec  ",
        "[7]",
        " ",
        "[12]",
        ":",
        "[00]",
        ":",
        "[00]",
        " host from ",
        "[139]",
        ".",
        "[139]",
        ".",
        "[149]",
        ".",
        "[231]",
        " port ",
        "[42039]",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    assert_eq!(split(line), want);
}

#[test]
fn a_run_at_the_start_at_the_end_and_alone() {
    assert_eq!(split("12ab"), vec!["[12]", "ab"]);
    assert_eq!(split("ab12"), vec!["ab", "[12]"]);
    assert_eq!(split("no digits at all"), vec!["no digits at all"]);
    assert_eq!(split("4"), vec!["[4]"]);
    assert_eq!(split("x"), vec!["x"]);
    assert_eq!(split(""), Vec::<String>::new());
}

#[test]
fn a_run_past_a_word_stops_at_every_offset() {
    // Text and digit runs of every length around a word, so each stop falls
    // at each byte of a word and in the tail.
    for a in 1..20 {
        for b in 1..20 {
            let s = format!("{}{}{}", "x".repeat(a), "7".repeat(b), "y".repeat(a));
            assert_eq!(
                split(&s),
                vec!["x".repeat(a), format!("[{}]", "7".repeat(b)), "y".repeat(a)],
                "{s}"
            );
        }
    }
}

#[test]
fn multi_byte_text_is_kept_whole() {
    assert_eq!(split("Grüße 東京1ü"), vec!["Grüße 東京", "[1]", "ü"]);
}

#[test]
fn the_other_spellings_of_the_terminator() {
    Split::parse_GROUPED()
        .parse_test("ab3c")
        .assert_success_is("ab|3c".to_string());
    Split::parse_BY_RUN()
        .parse_test("abcdefghij42")
        .assert_success_is("abcdefghij|42".to_string());
    Split::parse_UNTIL()
        .parse_test("xyz-Fq")
        .assert_success_is("xyz-|Fq".to_string());
    Split::parse_UNTIL()
        .parse_test("ghijklmnop")
        .assert_success_is("ghijklmnop|".to_string());
    Split::parse_MIXED()
        .parse_test("ab;3")
        .assert_success_is("ab|;3".to_string());
}

#[test]
fn discarded_runs_consume() {
    Split::parse_SKIP()
        .parse_test("version 12.34")
        .assert_success_is(34);
}

#[test]
fn class_runs() {
    Split::parse_HEX()
        .parse_test("0123456789abcdefABCDEFg")
        .assert_success_is("0123456789abcdefABCDEF|g".to_string());
    Split::parse_NUM()
        .parse_test("1234567890123")
        .assert_success_is(1234567890123);
    Split::parse_STAR()
        .parse_test("x1")
        .assert_success_is("|x1".to_string());
}

#[test]
fn an_empty_digit_run_expects_a_digit() {
    let e = match Split::parse_NUM().parse_test("x").inner {
        Ok(v) => panic!("unexpectedly succeeded: {v:?}"),
        Err(e) => e,
    };
    assert!(e.contains("expected a digit"), "{e}");
}

#[test]
fn over_bytes_the_same_and_checked() {
    let line = "Grüße 12 from 1.2.3.4!";
    let text = split(line);
    assert_eq!(split_bytes(line.as_bytes()).unwrap(), text);
    let e = split_bytes(b"ab\xff7").unwrap_err();
    assert!(e.contains("invalid UTF-8"), "{e}");
}
