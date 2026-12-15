//! `text(until(t))` and `bytes(until(t))` are the scan of `until(t)` itself,
//! without a `take` around it (Nikaia #3550).
//!
//! The tests hold each form of the scan - one literal, a longer one,
//! `line_ending`, two and three one-byte needles, needles of several bytes,
//! more needles than the scan takes, a class, `eof`, a terminator that is
//! tried and not scanned for - against the same capture written as two
//! elements, `text(until(t) "")`, which still goes through `take`: the same
//! text, and the same rest after it. Over text and over bytes.

use winnow::stream::LocatingSlice;
use winnow::Parser;
use winnow_grammar::testing::WinnowTestExt;
use winnow_grammar::{grammar, ParseBytes, ParseContext, ParseError};

// Each rule captures `until(t)` alone; its `_REF` the same with an empty
// literal after it. Both yield the capture and the rest of the input.
grammar! {
    grammar Text {
        pub LIT -> (&'a str, &'a str) = s:text(until(";")) r:text(until(eof)) -> { (s, r) }
        pub LIT_REF -> (&'a str, &'a str) = s:text(until(";") "") r:text(until(eof)) -> { (s, r) }
        pub LONG -> (&'a str, &'a str) = s:text(until("-->")) r:text(until(eof)) -> { (s, r) }
        pub LONG_REF -> (&'a str, &'a str) = s:text(until("-->") "") r:text(until(eof)) -> { (s, r) }
        pub LINE -> (&'a str, &'a str) = s:text(until(line_ending)) r:text(until(eof)) -> { (s, r) }
        pub LINE_REF -> (&'a str, &'a str) = s:text(until(line_ending) "") r:text(until(eof)) -> { (s, r) }
        pub TWO -> (&'a str, &'a str) = s:text(until((";" | ","))) r:text(until(eof)) -> { (s, r) }
        pub TWO_REF -> (&'a str, &'a str) = s:text(until((";" | ",")) "") r:text(until(eof)) -> { (s, r) }
        pub THREE -> (&'a str, &'a str) = s:text(until((";" | "," | "|"))) r:text(until(eof)) -> { (s, r) }
        pub THREE_REF -> (&'a str, &'a str) = s:text(until((";" | "," | "|")) "") r:text(until(eof)) -> { (s, r) }
        pub WIDE -> (&'a str, &'a str) = s:text(until((";" | "ab"))) r:text(until(eof)) -> { (s, r) }
        pub WIDE_REF -> (&'a str, &'a str) = s:text(until((";" | "ab")) "") r:text(until(eof)) -> { (s, r) }
        pub MANY -> (&'a str, &'a str) = s:text(until(("a" | "b" | "c" | "d"))) r:text(until(eof)) -> { (s, r) }
        pub MANY_REF -> (&'a str, &'a str) = s:text(until(("a" | "b" | "c" | "d")) "") r:text(until(eof)) -> { (s, r) }
        pub CLASS -> (&'a str, &'a str) = s:text(until(space1)) r:text(until(eof)) -> { (s, r) }
        pub CLASS_REF -> (&'a str, &'a str) = s:text(until(space1) "") r:text(until(eof)) -> { (s, r) }
        pub EOF -> (&'a str, &'a str) = s:text(until(eof)) r:text(until(eof)) -> { (s, r) }
        pub EOF_REF -> (&'a str, &'a str) = s:text(until(eof) "") r:text(until(eof)) -> { (s, r) }
        pub TRIED -> (&'a str, &'a str) = s:text(until(("x" digit))) r:text(until(eof)) -> { (s, r) }
        pub TRIED_REF -> (&'a str, &'a str) = s:text(until(("x" digit)) "") r:text(until(eof)) -> { (s, r) }
        // A syntactic rule: no whitespace before the only element.
        pub spaced -> (&'a str, &'a str) = s:text(until(";")) r:text(until(eof)) -> { (s, r) }
        pub spaced_REF -> (&'a str, &'a str) = s:text(until(";") "") r:text(until(eof)) -> { (s, r) }
    }
}

grammar! {
    grammar Bytes {
        input bytes;
        pub LIT -> (&'a [u8], &'a [u8]) = s:bytes(until(";")) r:bytes(until(eof)) -> { (s, r) }
        pub LIT_REF -> (&'a [u8], &'a [u8]) = s:bytes(until(";") "") r:bytes(until(eof)) -> { (s, r) }
        pub LONG -> (&'a [u8], &'a [u8]) = s:bytes(until("-->")) r:bytes(until(eof)) -> { (s, r) }
        pub LONG_REF -> (&'a [u8], &'a [u8]) = s:bytes(until("-->") "") r:bytes(until(eof)) -> { (s, r) }
        pub LINE -> (&'a [u8], &'a [u8]) = s:bytes(until(line_ending)) r:bytes(until(eof)) -> { (s, r) }
        pub LINE_REF -> (&'a [u8], &'a [u8]) = s:bytes(until(line_ending) "") r:bytes(until(eof)) -> { (s, r) }
        pub TWO -> (&'a [u8], &'a [u8]) = s:bytes(until((";" | ","))) r:bytes(until(eof)) -> { (s, r) }
        pub TWO_REF -> (&'a [u8], &'a [u8]) = s:bytes(until((";" | ",")) "") r:bytes(until(eof)) -> { (s, r) }
        pub THREE -> (&'a [u8], &'a [u8]) = s:bytes(until((";" | "," | "|"))) r:bytes(until(eof)) -> { (s, r) }
        pub THREE_REF -> (&'a [u8], &'a [u8]) = s:bytes(until((";" | "," | "|")) "") r:bytes(until(eof)) -> { (s, r) }
        pub WIDE -> (&'a [u8], &'a [u8]) = s:bytes(until((";" | "ab"))) r:bytes(until(eof)) -> { (s, r) }
        pub WIDE_REF -> (&'a [u8], &'a [u8]) = s:bytes(until((";" | "ab")) "") r:bytes(until(eof)) -> { (s, r) }
        pub MANY -> (&'a [u8], &'a [u8]) = s:bytes(until(("a" | "b" | "c" | "d"))) r:bytes(until(eof)) -> { (s, r) }
        pub MANY_REF -> (&'a [u8], &'a [u8]) = s:bytes(until(("a" | "b" | "c" | "d")) "") r:bytes(until(eof)) -> { (s, r) }
        pub CLASS -> (&'a [u8], &'a [u8]) = s:bytes(until(space1)) r:bytes(until(eof)) -> { (s, r) }
        pub CLASS_REF -> (&'a [u8], &'a [u8]) = s:bytes(until(space1) "") r:bytes(until(eof)) -> { (s, r) }
        pub EOF -> (&'a [u8], &'a [u8]) = s:bytes(until(eof)) r:bytes(until(eof)) -> { (s, r) }
        pub EOF_REF -> (&'a [u8], &'a [u8]) = s:bytes(until(eof) "") r:bytes(until(eof)) -> { (s, r) }
        pub TRIED -> (&'a [u8], &'a [u8]) = s:bytes(until(("x" digit))) r:bytes(until(eof)) -> { (s, r) }
        pub TRIED_REF -> (&'a [u8], &'a [u8]) = s:bytes(until(("x" digit)) "") r:bytes(until(eof)) -> { (s, r) }
        // A syntactic rule: no whitespace before the only element.
        pub spaced -> (&'a [u8], &'a [u8]) = s:bytes(until(";")) r:bytes(until(eof)) -> { (s, r) }
        pub spaced_REF -> (&'a [u8], &'a [u8]) = s:bytes(until(";") "") r:bytes(until(eof)) -> { (s, r) }
    }
}

grammar! {
    grammar BytesText {
        input bytes;
        pub LIT -> (&'a str, &'a str) = s:text(until(";")) r:text(until(eof)) -> { (s, r) }
        pub LIT_REF -> (&'a str, &'a str) = s:text(until(";") "") r:text(until(eof)) -> { (s, r) }
        pub LINE -> (&'a str, &'a str) = s:text(until(line_ending)) r:text(until(eof)) -> { (s, r) }
        pub LINE_REF -> (&'a str, &'a str) = s:text(until(line_ending) "") r:text(until(eof)) -> { (s, r) }
        pub THREE -> (&'a str, &'a str) = s:text(until((";" | "," | "|"))) r:text(until(eof)) -> { (s, r) }
        pub THREE_REF -> (&'a str, &'a str) = s:text(until((";" | "," | "|")) "") r:text(until(eof)) -> { (s, r) }
        pub MANY -> (&'a str, &'a str) = s:text(until(("a" | "b" | "c" | "d"))) r:text(until(eof)) -> { (s, r) }
        pub MANY_REF -> (&'a str, &'a str) = s:text(until(("a" | "b" | "c" | "d")) "") r:text(until(eof)) -> { (s, r) }
        pub TRIED -> (&'a str, &'a str) = s:text(until(("x" digit))) r:text(until(eof)) -> { (s, r) }
        pub TRIED_REF -> (&'a str, &'a str) = s:text(until(("x" digit)) "") r:text(until(eof)) -> { (s, r) }
        // A syntactic rule: no whitespace before the only element.
        pub spaced -> (&'a str, &'a str) = s:text(until(";")) r:text(until(eof)) -> { (s, r) }
        pub spaced_REF -> (&'a str, &'a str) = s:text(until(";") "") r:text(until(eof)) -> { (s, r) }
    }
}

/// Inputs that stop each terminator at its start, in its middle, not at all,
/// and at once.
const INPUTS: &[&str] = &[
    "",
    ";",
    "abc",
    "hello; world",
    "x,y|z;w",
    "zz--> -->",
    "line\r\nnext",
    "cr\rlf\nend",
    "q ab r",
    "tab\tspace end",
    "nox x1 y",
    "äöü;ß",
    "dcba",
];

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

macro_rules! agree_text {
    ($($name:ident $reference:ident),*) => {$(
        for input in INPUTS {
            assert_eq!(
                Text::$name().parse_test(input).inner.ok(),
                Text::$reference().parse_test(input).inner.ok(),
                "{} on {input:?}", stringify!($name),
            );
        }
    )*};
}

macro_rules! agree_bytes {
    ($grammar:ident: $($name:ident $reference:ident),*) => {$(
        for input in INPUTS {
            assert_eq!(
                bytes($grammar::$name(), input.as_bytes()),
                bytes($grammar::$reference(), input.as_bytes()),
                "{} on {input:?}", stringify!($name),
            );
        }
    )*};
}

#[test]
fn text_of_until_agrees_with_the_take() {
    agree_text!(
        parse_LIT parse_LIT_REF, parse_LONG parse_LONG_REF, parse_LINE parse_LINE_REF,
        parse_TWO parse_TWO_REF, parse_THREE parse_THREE_REF, parse_WIDE parse_WIDE_REF,
        parse_MANY parse_MANY_REF, parse_CLASS parse_CLASS_REF, parse_EOF parse_EOF_REF,
        parse_TRIED parse_TRIED_REF, parse_spaced parse_spaced_REF
    );
}

#[test]
fn bytes_of_until_agrees_with_the_take() {
    agree_bytes!(Bytes:
        parse_LIT parse_LIT_REF, parse_LONG parse_LONG_REF, parse_LINE parse_LINE_REF,
        parse_TWO parse_TWO_REF, parse_THREE parse_THREE_REF, parse_WIDE parse_WIDE_REF,
        parse_MANY parse_MANY_REF, parse_CLASS parse_CLASS_REF, parse_EOF parse_EOF_REF,
        parse_TRIED parse_TRIED_REF, parse_spaced parse_spaced_REF
    );
}

#[test]
fn text_of_until_over_bytes_agrees_with_the_take() {
    agree_bytes!(BytesText:
        parse_LIT parse_LIT_REF, parse_LINE parse_LINE_REF, parse_THREE parse_THREE_REF,
        parse_MANY parse_MANY_REF, parse_TRIED parse_TRIED_REF, parse_spaced parse_spaced_REF
    );
}

#[test]
fn the_capture_is_what_the_scan_passed() {
    assert_eq!(
        Text::parse_LIT().parse_test("ab;c").inner.ok(),
        Some(("ab", ";c"))
    );
    assert_eq!(
        Text::parse_LINE().parse_test("a\rb\r\nc").inner.ok(),
        Some(("a\rb", "\r\nc"))
    );
    assert_eq!(
        Text::parse_WIDE().parse_test("xyabz;").inner.ok(),
        Some(("xy", "abz;"))
    );
    assert_eq!(
        Text::parse_TRIED().parse_test("ax bx7c").inner.ok(),
        Some(("ax b", "x7c"))
    );
    assert_eq!(
        bytes(Bytes::parse_THREE(), b"\xff\x00|;").map(|(s, r)| (s.to_vec(), r.to_vec())),
        Some((b"\xff\x00".to_vec(), b"|;".to_vec()))
    );
    // Over bytes, `text` still checks what it captures.
    assert_eq!(bytes(BytesText::parse_LIT(), b"a\xff;"), None);
}
