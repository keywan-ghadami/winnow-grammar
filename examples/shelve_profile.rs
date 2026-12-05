//! The callgrind measure of `_state.shelve(text)` (ADR 30): one parse of
//! 200 000 rows of `station%2012;345`, chosen by the first argument, whose
//! action decodes the name - `%20` to a space - into a `String` of its own.
//! Blocks of 4 KiB, as in `held_profile`.
//!
//! | case | what runs |
//! |---|---|
//! | `none` | nothing: the input is built and dropped |
//! | `owned` | `_reader_each`, the item the decoded `String` itself: what an item that needs the text costs without `shelve` |
//! | `each` | `_reader_each`, the text shelved and the item a view of it |
//! | `str` | `_str_each`, the same in memory |
//! | `held` | `_reader_each_held`, the same, no item kept |
//! | `held_keep` | every item kept, and dropped at once |

use std::io::Cursor;
use std::ops::ControlFlow;
use winnow_grammar::rt::Reading;
use winnow_grammar::{grammar, ParseContext};

pub const ROWS: usize = 200_000;

/// `%20` as a space, into a text of its own.
pub fn decode(s: &str) -> String {
    s.replace("%20", " ")
}

grammar! {
    grammar Owned {
        use super::decode;

        #[stream(each)]
        pub rows -> usize = n:fold(row, || 0usize, |n: usize, _r: String| n + 1) -> { n }
        row -> String = s:until(";") ";" _v:i64 -> { decode(s) }
    }
}

grammar! {
    grammar Shelving {
        use super::decode;

        #[stream(each)]
        pub rows -> usize = n:fold(row, || 0usize, |n: usize, _r: &str| n + 1) -> { n }
        row -> &'a str = s:until(";") ";" _v:i64 -> {
            match _state.shelve(decode(s)) {
                Ok(t) => t,
                Err(_) => s,
            }
        }
    }
}

const READING: Reading = Reading::new(4096, 1 << 24);

fn owned(rows: &str) -> usize {
    let mut seen = 0usize;
    let r = Owned::parse_rows_reader_each(
        Cursor::new(rows.as_bytes()),
        &mut ParseContext::<()>::default(),
        READING,
        |s: &String| {
            seen += s.len();
            ControlFlow::<()>::Continue(())
        },
    );
    match r.unwrap() {
        ControlFlow::Continue(n) => n + seen,
        ControlFlow::Break(()) => unreachable!(),
    }
}

fn each(rows: &str) -> usize {
    let mut seen = 0usize;
    let r = Shelving::parse_rows_reader_each(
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

fn in_memory(rows: &str) -> usize {
    let mut seen = 0usize;
    let r = Shelving::parse_rows_str_each(rows, &mut ParseContext::<()>::default(), |s: &&str| {
        seen += s.len();
        ControlFlow::<()>::Continue(())
    });
    match r.unwrap() {
        ControlFlow::Continue(n) => n + seen,
        ControlFlow::Break(()) => unreachable!(),
    }
}

/// `KEEP`: every item kept and dropped at once, or none.
fn held<const KEEP: bool>(rows: &str) -> usize {
    let mut seen = 0usize;
    let r = Shelving::parse_rows_reader_each_held(
        Cursor::new(rows.as_bytes()),
        &mut ParseContext::<()>::default(),
        READING,
        |s: &&str, hold| {
            if KEEP {
                seen += hold.keep(*s).get().len();
            } else {
                seen += s.len();
            }
            ControlFlow::<()>::Continue(())
        },
    );
    match r.unwrap() {
        ControlFlow::Continue(n) => n + seen,
        ControlFlow::Break(()) => unreachable!(),
    }
}

fn main() {
    let case = std::env::args().nth(1).unwrap_or_default();
    let rows = "station%2012;345\n".repeat(ROWS);
    let sum = match case.as_str() {
        "none" => 0,
        "owned" => owned(&rows),
        "each" => each(&rows),
        "str" => in_memory(&rows),
        "held" => held::<false>(&rows),
        "held_keep" => held::<true>(&rows),
        _ => {
            eprintln!("usage: shelve_profile none|owned|each|str|held|held_keep");
            std::process::exit(2);
        }
    };
    println!("{sum}");
}
