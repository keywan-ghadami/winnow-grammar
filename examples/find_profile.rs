//! A scan for one of two bytes, `until(";" | "\n")`, over fields of three
//! lengths: what the search behind it (`src/rt/find.rs`) costs where it ends.
//!
//! On x86-64 the first 16 bytes are searched inline, the next 16 out of line
//! with SSE2, and the rest by memchr's AVX2 searcher. A field of each length
//! ends in one of the three.
//!
//! An example of its own (`docs/performance.md`: a new case belongs in an
//! example of its own).
//!
//! | case | what runs |
//! |---|---|
//! | `none` | nothing: the input of `short` is built and dropped |
//! | `short` | 200 000 lines of the 1BRC shape, a name of 9 bytes: `station12;345\n` |
//! | `mid` | the same with a name of 24 bytes: `Saint-Pierre-et-Miquelon;345\n` |
//! | `long` | the same with a name of 40 bytes |

use std::hint::black_box;
use winnow::stream::LocatingSlice;
use winnow::Parser;
use winnow_grammar::{grammar, ParseContext, ParseInput};

pub const ROWS: usize = 200_000;

grammar! {
    grammar Find {
        pub ROWS -> u64 = s:fold(ROW, || 0u64, |a: u64, v: u64| a + v) -> { s }
        ROW -> u64 = until(";" | "\n") ";" v:u64 "\n" -> { v }
    }
}

fn main() {
    let case = std::env::args().nth(1).unwrap_or_default();
    let name = match case.as_str() {
        "none" | "short" => "station12",
        "mid" => "Saint-Pierre-et-Miquelon",
        "long" => "Llanfairpwllgwyngyll-gogerychwyrndrobwll",
        other => panic!("unknown case {other:?}: none, short, mid or long"),
    };
    let rows = format!("{name};345\n").repeat(ROWS);
    let mut input = ParseInput {
        input: LocatingSlice::new(black_box(rows.as_str())),
        state: ParseContext::<()>::default(),
    };
    let sum = if case == "none" {
        0
    } else {
        Find::parse_ROWS()
            .parse_next(&mut input)
            .expect("the rows parse")
    };
    assert_eq!(sum, if case == "none" { 0 } else { 345 * ROWS as u64 });
    println!("{sum}");
}
