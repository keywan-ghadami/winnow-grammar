//! What `recover(rule, sync)` and `dec<T>(p)` cost, for callgrind: one parse
//! of 100 000 elements, chosen by the first argument. `scripts/compare-perf.sh`
//! runs every case (docs/performance.md).
//!
//! | case | what runs |
//! |---|---|
//! | `none` | nothing: the input is built and dropped |
//! | `plain` / `cut` | `recover(stmt, ";")*`, every statement matching, without and with a cut `=>` in the statement |
//! | `refuses` | as `cut`, with an action that may end the parse with a cut of its own, which `recover` has to tell from a `=>`'s |
//! | `stream` | as `cut`, from a `#[stream]` reader |
//! | `broken` | as `plain`, every second statement broken and skipped |
//! | `dec` / `dec_eager` | `dec<u32>(digit+)`, one a line, in the fast pass and in the diagnosing one |
//!
//! A statement broken after its cut has no case: it ends the parse in
//! revisions before Nikaia #1216.

use winnow::stream::LocatingSlice;
use winnow::Parser;
use winnow_grammar::{grammar, Diagnose, ParseContext, ParseError, ParseInput};

const N: usize = 100_000;

grammar! {
    grammar Recovers {
        pub plain -> usize = xs:recover(plain_stmt, ";")* -> { xs.iter().flatten().count() }
        plain_stmt -> u32 = "let" raw_ident "=" v:u32 ";" -> { v }

        pub cut -> usize = xs:recover(cut_stmt, ";")* -> { xs.iter().flatten().count() }
        cut_stmt -> u32 = "let" => raw_ident "=" v:u32 ";" -> { v }
    }
}

grammar! {
    grammar Refuses {
        pub file -> usize = xs:recover(stmt, ";")* -> { xs.iter().flatten().count() }
        stmt -> u32 = "let" => raw_ident "=" v:u32 ";" -> {
            if v == u32::MAX {
                return Err(winnow::error::ErrMode::Cut(
                    <__WgEr as winnow_grammar::error::Diagnostics>::external(input, "too large"),
                ));
            }
            v
        }
    }
}

grammar! {
    grammar Streams {
        #[stream]
        pub file -> usize = n:fold(ITEM, || 0usize, |n: usize, x: Option<u32>| n + usize::from(x.is_some())) -> { n }
        ITEM -> Option<u32> = x:recover(stmt, "\n") "\n"? -> { x }
        stmt -> u32 = "let" => raw_ident "=" v:u32 ";" -> { v }
    }
}

grammar! {
    grammar Numbers {
        pub LINES -> usize = n:fold(LINE, || 0usize, |n: usize, _v: u32| n + 1) -> { n }
        LINE -> u32 = v:dec<u32>(digit+) "\n" -> { v }
    }
}

fn run<'a>(
    mut p: impl Parser<ParseInput<'a, ()>, usize, ParseError>,
    text: &'a str,
    diagnose: Diagnose,
) -> usize {
    p.parse_next(&mut ParseInput {
        input: LocatingSlice::new(text),
        state: ParseContext::<()> {
            diagnose,
            ..Default::default()
        },
    })
    .unwrap()
}

fn main() {
    let good: String = (0..N).map(|i| format!("let v{i} = {i};\n")).collect();
    let half: String = (0..N)
        .map(|i| match i % 2 {
            0 => format!("let v{i} = {i};\n"),
            _ => format!("let v{i} = x{i};\n"),
        })
        .collect();
    let numbers: String = (0..N).map(|i| format!("{i}\n")).collect();
    let fast = Diagnose::Replay;
    let (n, want) = match std::env::args().nth(1).unwrap_or_default().as_str() {
        "none" => (N, N),
        "plain" => (run(Recovers::parse_plain(), &good, fast), N),
        "cut" => (run(Recovers::parse_cut(), &good, fast), N),
        "refuses" => (run(Refuses::parse_file(), &good, fast), N),
        "stream" => {
            let mut ctx = ParseContext::<()>::default();
            let r = std::io::Cursor::new(good.as_bytes());
            let read = winnow_grammar::rt::Reading::default();
            (Streams::parse_file_reader(r, &mut ctx, read).unwrap(), N)
        }
        "broken" => (run(Recovers::parse_plain(), &half, fast), N / 2),
        "dec" => (run(Numbers::parse_LINES(), &numbers, fast), N),
        "dec_eager" => (run(Numbers::parse_LINES(), &numbers, Diagnose::Eager), N),
        _ => {
            eprintln!("usage: recover_profile none|plain|cut|refuses|stream|broken|dec|dec_eager");
            std::process::exit(2);
        }
    };
    assert_eq!(n, want);
    println!("{n} {}", good.len() + half.len() + numbers.len());
}
