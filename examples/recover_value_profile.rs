//! What `recover(rule, sync, |e, at| …)` costs, for callgrind: one parse of
//! 100 000 statements, chosen by the first argument. `scripts/compare-perf.sh`
//! runs every case (docs/performance.md).
//!
//! | case | what runs |
//! |---|---|
//! | `none` | nothing: the input is built and dropped |
//! | `plain` | `recover(stmt, ";")*`, every statement matching: what the others are next to |
//! | `value` | the same with a closure, which is never called |
//! | `stream` | as `value`, from a `#[stream]` reader |
//! | `broken` | as `value`, every tenth statement broken, diagnosed and handed to the closure |

use winnow::stream::LocatingSlice;
use winnow::Parser;
use winnow_grammar::{grammar, ParseContext, ParseError, ParseInput};

const N: usize = 100_000;

/// A statement, or the offset of the mistake in it.
#[derive(Clone, Copy)]
pub enum Stmt {
    Let(u32),
    Broken(usize),
}

fn good(x: &Stmt) -> bool {
    match x {
        Stmt::Let(v) => *v < u32::MAX,
        Stmt::Broken(at) => *at == usize::MAX,
    }
}

grammar! {
    grammar Memory {
        pub plain -> usize = xs:recover(stmt, ";")* -> { xs.iter().flatten().filter(|x| good(x)).count() }
        pub value -> usize = xs:recover(stmt, ";", |e, _| Stmt::Broken(e.offset))* -> {
            xs.iter().filter(|x| good(x)).count()
        }
        stmt -> Stmt = "let" => raw_ident "=" v:u32 ";" -> { Stmt::Let(v) }
    }
}

grammar! {
    grammar Streams {
        #[stream]
        pub file -> usize = n:fold(ITEM, || 0usize, |n: usize, x: Stmt| n + usize::from(good(&x))) -> { n }
        ITEM -> Stmt = x:recover(stmt, "\n", |e, _| Stmt::Broken(e.offset)) "\n"? -> { x }
        stmt -> Stmt = "let" => raw_ident "=" v:u32 ";" -> { Stmt::Let(v) }
    }
}

fn run<'a>(mut p: impl Parser<ParseInput<'a, ()>, usize, ParseError>, text: &'a str) -> usize {
    p.parse_next(&mut ParseInput {
        input: LocatingSlice::new(text),
        state: ParseContext::<()>::default(),
    })
    .unwrap()
}

fn main() {
    let good: String = (0..N).map(|i| format!("let v{i} = {i};\n")).collect();
    let some: String = (0..N)
        .map(|i| match i % 10 {
            0 => format!("let v{i} = x{i};\n"),
            _ => format!("let v{i} = {i};\n"),
        })
        .collect();
    let (n, want) = match std::env::args().nth(1).unwrap_or_default().as_str() {
        "none" => (N, N),
        "plain" => (run(Memory::parse_plain(), &good), N),
        "value" => (run(Memory::parse_value(), &good), N),
        "stream" => {
            let mut ctx = ParseContext::<()>::default();
            let r = std::io::Cursor::new(good.as_bytes());
            let read = winnow_grammar::rt::Reading::default();
            (Streams::parse_file_reader(r, &mut ctx, read).unwrap(), N)
        }
        "broken" => (run(Memory::parse_value(), &some), N / 10 * 9),
        _ => {
            eprintln!("usage: recover_value_profile none|plain|value|stream|broken");
            std::process::exit(2);
        }
    };
    assert_eq!(n, want);
    println!("{n} {}", good.len() + some.len());
}
