//! The callgrind measure of `parse_<rule>_reader_each_held` (ADR 29): one
//! parse of 200 000 rows of `station12;345`, chosen by the first argument,
//! next to `parse_<rule>_reader_each` over the same. Blocks of 4 KiB, so
//! that the stream changes buffers some 700 times. A row ends in `\n`, or,
//! in the `_flat` cases, in a space: input without a newline, whose excerpt
//! line reaches back to the start.
//!
//! | case | what runs |
//! |---|---|
//! | `none` | nothing: the input is built and dropped |
//! | `str` | `_str_each`: the same parse in memory, the baseline |
//! | `each` | `_reader_each`: one buffer, reused in place |
//! | `held` | `_reader_each_held`, no item kept |
//! | `held_keep` | every item kept, and dropped at once |
//! | `held_view` | the first item kept for the whole parse |
//! | `held_all` | every item kept to the end, in a `Vec` sized up front |
//! | `each_flat`, `held_flat`, `held_view_flat` | the same without a newline |

use std::io::Cursor;
use std::ops::ControlFlow;
use winnow_grammar::rt::Reading;
use winnow_grammar::{grammar, ParseContext};

pub const ROWS: usize = 200_000;

grammar! {
    grammar Rows {
        #[stream(each)]
        pub rows -> usize = n:fold(row, || 0usize, |n: usize, _r: &str| n + 1) -> { n }
        row -> &'a str = s:raw_ident ";" _v:i64 -> { s }
    }
}

const READING: Reading = Reading::new(4096, 1 << 24);

fn in_memory(rows: &str) -> usize {
    let mut seen = 0usize;
    let r = Rows::parse_rows_str_each(rows, &mut ParseContext::<()>::default(), |s: &&str| {
        seen += s.len();
        ControlFlow::<()>::Continue(())
    });
    match r.unwrap() {
        ControlFlow::Continue(n) => n + seen,
        ControlFlow::Break(()) => unreachable!(),
    }
}

/// Every item kept until the parse has ended: as many buffers lent as the
/// input fills, so that the pool never runs dry.
fn held_all(rows: &str) -> usize {
    let mut kept = Vec::with_capacity(ROWS);
    let lend = rows.len() / READING.block + 2;
    let r = Rows::parse_rows_reader_each_held(
        Cursor::new(rows.as_bytes()),
        &mut ParseContext::<()>::default(),
        READING.with_buffers(lend),
        |s: &&str, hold| {
            kept.push(hold.keep(*s));
            ControlFlow::<()>::Continue(())
        },
    );
    let seen: usize = kept.iter().map(|k| k.get().len()).sum();
    match r.unwrap() {
        ControlFlow::Continue(n) => n + seen,
        ControlFlow::Break(()) => unreachable!(),
    }
}

fn each(rows: &str) -> usize {
    let mut seen = 0usize;
    let r = Rows::parse_rows_reader_each(
        Cursor::new(rows.as_bytes()),
        &mut ParseContext::<()>::default(),
        READING,
        |s: &&str| {
            seen += s.len();
            ControlFlow::<()>::Continue(())
        },
    );
    match r.unwrap() {
        ControlFlow::Continue(n) => n + seen,
        ControlFlow::Break(()) => unreachable!(),
    }
}

/// `KEEP`: 0 none, 1 every item at once, 2 the first for good. A constant,
/// so that each case is a closure of its own, measured without the others.
fn held<const KEEP: u8>(rows: &str) -> usize {
    let mut seen = 0usize;
    let mut first = None;
    let r = Rows::parse_rows_reader_each_held(
        Cursor::new(rows.as_bytes()),
        &mut ParseContext::<()>::default(),
        READING,
        |s: &&str, hold| {
            match KEEP {
                0 => seen += s.len(),
                1 => seen += hold.keep(*s).get().len(),
                _ => {
                    first.get_or_insert_with(|| hold.keep(*s));
                    seen += s.len();
                }
            }
            ControlFlow::<()>::Continue(())
        },
    );
    let first = first.map_or(0, |k| k.get().len());
    match r.unwrap() {
        ControlFlow::Continue(n) => n + seen + first,
        ControlFlow::Break(()) => unreachable!(),
    }
}

fn main() {
    let case = std::env::args().nth(1).unwrap_or_default();
    let flat = case.ends_with("_flat");
    let rows = if flat {
        "station12;345 ".repeat(ROWS)
    } else {
        "station12;345\n".repeat(ROWS)
    };
    let sum = match case.as_str() {
        "none" => 0,
        "str" => in_memory(&rows),
        "held_all" => held_all(&rows),
        "each" | "each_flat" => each(&rows),
        "held" | "held_flat" => held::<0>(&rows),
        "held_keep" => held::<1>(&rows),
        "held_view" | "held_view_flat" => held::<2>(&rows),
        _ => {
            eprintln!(
                "usage: held_profile none|str|each|held|held_keep|held_view|held_all|each_flat|held_flat|held_view_flat"
            );
            std::process::exit(2);
        }
    };
    println!("{sum}");
}
