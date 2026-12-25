//! A byte grammar that makes text of a stream: where the bytes read so far end
//! says nothing about the text, so a character they cut off is waited for. One
//! that is not UTF-8, or that the input itself cuts off, is the error it is in
//! memory.

use winnow::stream::LocatingSlice;
use winnow::Parser;
use winnow_grammar::rt::{InputOf, Reading};
use winnow_grammar::{grammar, Diagnose, ParseContext, ParseError};

// One grammar each: how far a stream looks ahead is up to the longest a
// grammar's parsers do, and a grammar with `any` looks a whole character ahead.
grammar! {
    grammar Untils {
        input bytes;
        WS -> () = "" -> { () }
        #[stream]
        pub all -> Vec<String> = xs:fold(UNTIL, Vec::new, |mut v: Vec<String>, x: String| { v.push(x); v }) eof -> { xs }
        UNTIL -> String = "n" s:text(until(";")) ";" "\n" -> { s.to_string() }
    }
}

grammar! {
    grammar Idents {
        input bytes;
        WS -> () = "" -> { () }
        #[stream]
        pub all -> Vec<String> = xs:fold(IDENT, Vec::new, |mut v: Vec<String>, x: String| { v.push(x); v }) eof -> { xs }
        IDENT -> String = s:raw_ident ";" "\n" -> { s.to_string() }
    }
}

grammar! {
    grammar Texts {
        input bytes;
        WS -> () = "" -> { () }
        #[stream]
        pub all -> Vec<String> = xs:fold(TEXT, Vec::new, |mut v: Vec<String>, x: String| { v.push(x); v }) eof -> { xs }
        TEXT -> String = "n" s:text(any{12}) ";" "\n" -> { s.to_string() }
    }
}

grammar! {
    grammar Strings {
        input bytes;
        WS -> () = "" -> { () }
        #[stream]
        pub all -> Vec<String> = xs:fold(STRING, Vec::new, |mut v: Vec<String>, x: String| { v.push(x); v }) eof -> { xs }
        STRING -> String = s:string ";" "\n" -> { s.to_string() }
    }
}

grammar! {
    grammar Skipped {
        input bytes;
        WS -> () = "" -> { () }
        #[stream]
        pub all -> Vec<String> = xs:fold(SKIPPED, Vec::new, |mut v: Vec<String>, x: Option<String>| { v.push(x.unwrap_or_default()); v }) eof -> { xs }
        SKIPPED -> Option<String> = x:recover(UNTIL, "\n") -> { x }
        UNTIL -> String = "n" s:text(until(";")) ";" "\n" -> { s.to_string() }
    }
}

struct Trickle<'d>(&'d [u8], usize);

impl std::io::Read for Trickle<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.1.min(buf.len()).min(self.0.len());
        buf[..n].copy_from_slice(&self.0[..n]);
        self.0 = &self.0[n..];
        Ok(n)
    }
}

type Said = Result<Vec<String>, (usize, Option<u8>)>;

fn said(r: Result<Vec<String>, ParseError>) -> Said {
    r.map_err(|e| (e.offset, e.invalid_utf8))
}

macro_rules! agrees {
    ($grammar:ident, $src:expr, $want:expr) => {{
        let src: &[u8] = $src;
        let want: Said = $want;
        for diagnose in [Diagnose::Replay, Diagnose::ReplayInPlace, Diagnose::Eager] {
            let cx = || ParseContext::<()> {
                diagnose,
                ..Default::default()
            };
            let mut i = InputOf {
                input: LocatingSlice::new(src),
                state: cx(),
            };
            assert_eq!(
                said($grammar::parse_all().parse_next(&mut i)),
                want,
                "in memory"
            );
            for step in 1..=7 {
                let r = $grammar::parse_all_reader(
                    Trickle(src, step),
                    &mut cx(),
                    Reading::new(16, 256),
                );
                assert_eq!(said(r), want, "{diagnose:?}, {step} bytes a read");
            }
        }
    }};
}

fn all(xs: &[&str]) -> Said {
    Ok(xs.iter().map(|x| x.to_string()).collect())
}

/// What the end of a read cuts off is waited for.
mod cut_off_by_the_window {
    use super::*;

    #[test]
    fn in_until() {
        let src = "nä;\nnmany letters, €uro;\nn🦀 and more of them 🦀;\n".as_bytes();
        agrees!(
            Untils,
            src,
            all(&["ä", "many letters, €uro", "🦀 and more of them 🦀"])
        );
    }

    #[test]
    fn in_raw_ident() {
        let src = "ä;\nmanyletterséy;\nandmoreofthemñ;\n".as_bytes();
        agrees!(Idents, src, all(&["ä", "manyletterséy", "andmoreofthemñ"]));
    }

    #[test]
    fn in_any() {
        let src = "nabcdefghijkä;\nnabcdefghij€🦀;\n".as_bytes();
        agrees!(Texts, src, all(&["abcdefghijkä", "abcdefghij€🦀"]));
    }

    #[test]
    fn in_string() {
        let src = "\"many letters, €\";\n\"🦀\";\n".as_bytes();
        agrees!(Strings, src, all(&["many letters, €", "🦀"]));
    }

    #[test]
    fn in_recover() {
        let src = "nmany letters, ä;\nx and more of them €🦀\nn€;\n".as_bytes();
        agrees!(Skipped, src, all(&["many letters, ä", "", "€"]));
    }
}

#[test]
fn a_byte_that_is_not_utf8_is_the_error_still() {
    // `0xe2 0x82` begins a `€`; what follows does not go on with it.
    for (src, at, byte) in [
        (&b"na;\nn\xff;\nnb;\n"[..], 5, 0xff),
        (b"na;\nnmany letters\xe2\x82;\nnb;\n", 17, 0xe2),
    ] {
        agrees!(Untils, src, Err((at, Some(byte))));
        agrees!(Skipped, src, Err((at, Some(byte))));
    }
}

#[test]
fn a_character_the_input_cuts_off_is_an_error() {
    let src = b"na;\nnmany letters\xe2\x82";
    agrees!(Untils, src, Err((17, Some(0xe2))));
}
