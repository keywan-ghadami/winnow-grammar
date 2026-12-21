//! `until(t; max: n)` and `until(t; keep: n)` (ADR 31) in memory: `max:`
//! is a condition on the length of the field - more than `n` bytes before
//! `t` is no match, and the next alternative is tried - and `keep:` always
//! matches and yields the field's first `n` bytes, the rest skipped up to
//! `t`. Over text and over bytes, with the scans the terminators take.

use winnow::stream::LocatingSlice;
use winnow::Parser;
use winnow_grammar::testing::WinnowTestExt;
use winnow_grammar::{grammar, ParseBytes, ParseContext, ParseError};

const CAP: usize = 4;

grammar! {
    grammar Text {
        // A short field is a name, a long one falls through to the next.
        pub FIELD -> (bool, &'a str) =
            s:text(until(";"; max: 3)) ";" -> { (true, s) }
          | s:text(until(";")) ";" -> { (false, s) }
        pub LINE -> (bool, &'a str) =
            s:text(until(line_ending; max: 3)) line_ending -> { (true, s) }
          | s:text(until(line_ending)) line_ending -> { (false, s) }
        // A needle of two bytes, and one the scan does not look for.
        pub WIDE -> (bool, &'a str) =
            s:text(until("-->"; max: 3)) "-->" -> { (true, s) }
          | s:text(until("-->")) "-->" -> { (false, s) }
        pub TRIED -> (bool, &'a str) =
            s:text(until(("x" digit); max: 3)) "x" -> { (true, s) }
          | s:text(until(("x" digit))) "x" -> { (false, s) }
        // The head of a field, its length any; the rest is read past.
        pub HEAD -> (&'a str, &'a str) =
            h:text(until(("\t" | "\n"); keep: CAP)) r:text(until(eof)) -> { (h, r) }
        pub HEAD_LINE -> (&'a str, &'a str) =
            h:text(until(line_ending; keep: 2 + 1)) r:text(until(eof)) -> { (h, r) }
        pub HEAD_EOF -> &'a str = h:text(until(eof; keep: CAP)) -> { h }
    }
}

grammar! {
    grammar Bytes {
        input bytes;
        pub FIELD -> (bool, &'a [u8]) =
            s:bytes(until(";"; max: 3)) ";" -> { (true, s) }
          | s:bytes(until(";")) ";" -> { (false, s) }
        pub HEAD -> (&'a [u8], &'a [u8]) =
            h:bytes(until(("\t" | "\n"); keep: CAP)) r:bytes(until(eof)) -> { (h, r) }
    }
}

fn bytes<'a, O>(
    mut p: impl Parser<ParseBytes<'a, ()>, O, ParseError>,
    input: &'a [u8],
) -> Option<O> {
    let mut stream = ParseBytes {
        input: LocatingSlice::new(input),
        state: ParseContext::default(),
    };
    p.parse_next(&mut stream).ok()
}

#[test]
fn max_falls_to_the_next_alternative() {
    assert_eq!(
        Text::parse_FIELD().parse_test("abc;").inner.ok(),
        Some((true, "abc"))
    );
    assert_eq!(
        Text::parse_FIELD().parse_test("abcd;").inner.ok(),
        Some((false, "abcd"))
    );
    assert_eq!(
        Text::parse_FIELD().parse_test(";").inner.ok(),
        Some((true, ""))
    );
    assert_eq!(
        Text::parse_LINE().parse_test("abc\r\n").inner.ok(),
        Some((true, "abc"))
    );
    assert_eq!(
        Text::parse_LINE().parse_test("abcd\n").inner.ok(),
        Some((false, "abcd"))
    );
    assert_eq!(
        Text::parse_WIDE().parse_test("ab-->").inner.ok(),
        Some((true, "ab"))
    );
    assert_eq!(
        Text::parse_WIDE().parse_test("abcd-->").inner.ok(),
        Some((false, "abcd"))
    );
    assert_eq!(Text::parse_TRIED().parse_test("abx1").inner.ok(), None);
    assert_eq!(Text::parse_TRIED().parse_test("abx1x").inner.ok(), None);
    assert_eq!(
        bytes(Bytes::parse_FIELD(), b"abc;"),
        Some((true, &b"abc"[..]))
    );
    assert_eq!(
        bytes(Bytes::parse_FIELD(), b"abcd;"),
        Some((false, &b"abcd"[..]))
    );
}

#[test]
fn keep_yields_the_head_and_reads_on() {
    assert_eq!(
        Text::parse_HEAD().parse_test("ab\tz").inner.ok(),
        Some(("ab", "\tz"))
    );
    assert_eq!(
        Text::parse_HEAD().parse_test("abcdefg\tz").inner.ok(),
        Some(("abcd", "\tz"))
    );
    assert_eq!(
        Text::parse_HEAD().parse_test("abcdefg\nz").inner.ok(),
        Some(("abcd", "\nz"))
    );
    assert_eq!(
        Text::parse_HEAD().parse_test("abcdefg").inner.ok(),
        Some(("abcd", ""))
    );
    // A character is not cut: the head ends before the one that would be.
    assert_eq!(
        Text::parse_HEAD().parse_test("abcäö\t").inner.ok(),
        Some(("abc", "\t"))
    );
    assert_eq!(
        Text::parse_HEAD_LINE().parse_test("abcdef\r\nz").inner.ok(),
        Some(("abc", "\r\nz"))
    );
    assert_eq!(
        Text::parse_HEAD_EOF().parse_test("abcdef").inner.ok(),
        Some("abcd")
    );
    assert_eq!(
        bytes(Bytes::parse_HEAD(), b"abcdefg\tz"),
        Some((&b"abcd"[..], &b"\tz"[..]))
    );
}
