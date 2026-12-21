//! The callgrind measure of `emit` (ADR 28): one parse of 200 000 rows of
//! `station12;345`, chosen by the first argument, through
//! `parse_<rule>_reader_each` in blocks of 4 KiB. The row's action emits its
//! value once, or twice - the second value of a step goes to the sink's
//! cold path (`Sink::push_more`).
//!
//! | case | what runs |
//! |---|---|
//! | `none` | nothing: the input is built and dropped |
//! | `item` | the rows as items, no emit: the baseline |
//! | `one` | every row emits one value, the item is nothing |
//! | `two` | every row emits two values |

use std::io::Cursor;
use std::ops::ControlFlow;
use winnow_grammar::rt::Reading;
use winnow_grammar::{grammar, ParseContext};

pub const ROWS: usize = 200_000;

grammar! {
    grammar Items {
        #[stream(each)]
        pub rows -> usize = n:fold(row, || 0usize, |n: usize, _r: i64| n + 1) -> { n }
        row -> i64 = _s:raw_ident ";" v:i64 -> { v }
    }
}

grammar! {
    grammar One {
        #[stream(each)]
        pub rows -> usize = n:fold(row, || 0usize, |n: usize, _r: i64| n + 1) -> { n }
        row -> i64 = _s:raw_ident ";" v:i64 -> { _state.emit(v); 0 }
    }
}

grammar! {
    grammar Two {
        #[stream(each)]
        pub rows -> usize = n:fold(row, || 0usize, |n: usize, _r: i64| n + 1) -> { n }
        row -> i64 = _s:raw_ident ";" v:i64 -> { _state.emit(v); _state.emit(-v); 0 }
    }
}

const READING: Reading = Reading::new(4096, 1 << 24);

macro_rules! run {
    ($g:ident, $rows:expr) => {{
        let mut seen = 0i64;
        let r = $g::parse_rows_reader_each(
            Cursor::new($rows.as_bytes()),
            &mut ParseContext::<()>::default(),
            READING,
            |v: &i64| {
                seen = seen.wrapping_add(*v + 1);
                ControlFlow::<()>::Continue(())
            },
        );
        match r.unwrap() {
            ControlFlow::Continue(n) => n as i64 + seen,
            ControlFlow::Break(()) => unreachable!(),
        }
    }};
}

fn main() {
    let case = std::env::args().nth(1).unwrap_or_default();
    let rows = "station12;345\n".repeat(ROWS);
    let sum = match case.as_str() {
        "none" => 0,
        "item" => run!(Items, rows),
        "one" => run!(One, rows),
        "two" => run!(Two, rows),
        _ => {
            eprintln!("usage: emit_profile none|item|one|two");
            std::process::exit(2);
        }
    };
    println!("{sum}");
}
