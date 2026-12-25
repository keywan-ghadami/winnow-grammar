//! An action's refusal is the error (Nikaia #2624).
//!
//! `Ch` reads a character and then its guard: tried on the byte after a
//! value it fails one character past that byte, which is farther than where
//! the action that refuses the finished list stands. The refusal wins, in
//! memory and in a stream, whatever the diagnosing mode.

use std::io::Read;
use winnow::stream::LocatingSlice;
use winnow::Parser;
use winnow_grammar::error::{Diagnostics, ParseError};
use winnow_grammar::rt::Reading;
use winnow_grammar::{grammar, Diagnose, ParseContext, ParseInput};

grammar! {
    grammar Refuses {
        rule WS = "" -> { }

        rule Ch -> () = x:any if(x != ',' && x != '}' && x != ';') -> { () }
        rule Item -> &'a str = s:text(Ch+) -> { s }
        rule List -> usize = first:Item rest:More* -> { let _ = first; 1 + rest.len() }
        rule More -> &'a str = "," i:Item -> { i }

        // Two items or a refusal, at the end of the list.
        rule Two -> usize = n:List -> {
            if n != 2 {
                return Err(::winnow_grammar::winnow::error::ErrMode::Cut(
                    <__WgEr as Diagnostics>::refusal(input, format!("{n} items, not 2")),
                ));
            }
            n
        }
        pub rule braces -> usize = "{" n:Two "}" -> { n }

        // The same refusal, placed at the list's start by the action.
        rule Placed -> usize = n:List @ at => "" -> {
            if n != 2 {
                let mut e = ParseError::from_stream(input).with_message("two items").decided();
                e.offset = at.start;
                return Err(::winnow_grammar::winnow::error::ErrMode::Cut(
                    <__WgEr as Diagnostics>::from_parse_error(e),
                ));
            }
            n
        }
        pub rule placed -> usize = "{" n:Placed "}" -> { n }

        // `external` ranks by progress, as it always did.
        rule Outside -> usize = n:List -> {
            if n != 2 {
                return Err(::winnow_grammar::winnow::error::ErrMode::Cut(
                    <__WgEr as Diagnostics>::external(input, "two items"),
                ));
            }
            n
        }
        pub rule outside -> usize = "{" n:Outside "}" -> { n }

        // The prefix records its failure in a step before the item's: `zz`
        // is wanted at offset 6, the item refuses at offset 4.
        #[stream]
        pub rule doc -> usize = _p:Far n:fold(Line, || 0usize, |n: usize, _l: usize| n + 1) eof -> { n }
        rule Far -> () = ("{" "a" ",b" "}" ";" "zz")? -> { () }
        rule Line -> usize = "{" n:Two3 "}" ";" -> { n }
        rule Two3 -> usize = n:List -> {
            if n == 2 {
                return Err(::winnow_grammar::winnow::error::ErrMode::Cut(
                    <__WgEr as Diagnostics>::refusal(input, "just 2 items"),
                ));
            }
            n
        }
    }
}

const EVERY_MODE: &[Diagnose] = &[Diagnose::Replay, Diagnose::ReplayInPlace, Diagnose::Eager];

fn context(diagnose: Diagnose) -> ParseContext<()> {
    ParseContext::<()> {
        diagnose,
        ..Default::default()
    }
}

fn input(text: &str, diagnose: Diagnose) -> ParseInput<'_, ()> {
    ParseInput {
        input: LocatingSlice::new(text),
        state: context(diagnose),
    }
}

#[test]
fn a_refusal_wins_over_a_farther_record() {
    for &mode in EVERY_MODE {
        assert_eq!(
            Refuses::parse_braces().parse_next(&mut input("{a,b}", mode)),
            Ok(2)
        );
        let e = Refuses::parse_braces()
            .parse_next(&mut input("{a}", mode))
            .unwrap_err();
        assert_eq!((e.offset, e.headline().as_str()), (2, "1 items, not 2"));
        assert!(e.also_possible().is_empty(), "{e:?}");
    }
}

#[test]
fn a_refusal_the_action_placed_stays_there() {
    for &mode in EVERY_MODE {
        let e = Refuses::parse_placed()
            .parse_next(&mut input("{abc}", mode))
            .unwrap_err();
        assert_eq!((e.offset, e.headline().as_str()), (1, "two items"));
    }
}

#[test]
fn an_external_error_still_ranks_by_progress() {
    let e = Refuses::parse_outside()
        .parse_next(&mut input("{a}", Diagnose::Replay))
        .unwrap_err();
    assert_eq!(e.offset, 3, "{e:?}");
}

struct Trickle<'d>(&'d [u8], usize);

impl Read for Trickle<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.1.min(buf.len()).min(self.0.len());
        buf[..n].copy_from_slice(&self.0[..n]);
        self.0 = &self.0[n..];
        Ok(n)
    }
}

#[test]
fn a_refusal_wins_in_a_stream_as_in_memory() {
    let small = Reading::new(16, 256);
    for (text, at) in [("{a,b};", 4), ("{a};{a,b,c};{c,d};", 16)] {
        for &mode in EVERY_MODE {
            let mem = Refuses::parse_doc()
                .parse_next(&mut input(text, mode))
                .unwrap_err();
            assert_eq!((mem.offset, mem.headline().as_str()), (at, "just 2 items"));
            for step in [1, 2, 3, 1 << 20] {
                let got = Refuses::parse_doc_reader(
                    Trickle(text.as_bytes(), step),
                    &mut context(mode),
                    small,
                )
                .unwrap_err();
                assert_eq!(
                    (got.offset, got.headline()),
                    (mem.offset, mem.headline()),
                    "{text:?} {mode:?} step {step}"
                );
            }
            let got = Refuses::parse_doc_slice(text.as_bytes(), &mut context(mode)).unwrap_err();
            assert_eq!((got.offset, got.headline()), (mem.offset, mem.headline()));
        }
    }
}

grammar! {
    grammar Backtracks {
        rule WS = "" -> { }

        rule No -> () = c:any -> {
            if c == 'a' {
                return Err(::winnow_grammar::winnow::error::ErrMode::Backtrack(
                    <__WgEr as Diagnostics>::refusal(input, "no `a`"),
                ));
            }
        }
        pub rule option -> () = No? "a" "b" "c" -> { () }
        pub rule choice -> () = No -> { () } | "a" "b" "c" -> { () }
    }
}

#[test]
fn a_refusal_that_backtracks_hides_nothing_after_it() {
    // The parse went on past the refusal, to the `c` that is missing.
    for &mode in EVERY_MODE {
        for e in [
            Backtracks::parse_option().parse_next(&mut input("abx", mode)),
            Backtracks::parse_choice().parse_next(&mut input("abx", mode)),
        ] {
            let e = e.unwrap_err();
            assert_eq!(e.offset, 2, "{mode:?} {e:?}");
            assert!(e.headline().contains('c'), "{e:?}");
        }
    }
}
