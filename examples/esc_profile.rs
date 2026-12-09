//! A fold whose item has a cut `=>`, next to the same fold without one: what
//! the cut costs per item when nothing fails.
//!
//! The case for it is one that went wrong without a test failing (Nikaia
//! #3504): a pointer into the context that reaches a function LLVM cannot
//! see into - a `Vec`'s drop in another codegen unit, the cold path of
//! `cut_end` - makes the whole input escape, and the fold then loads its
//! position from memory on every item instead of keeping it in a register.
//! `cut` against `nocut` is that price.
//!
//! An example of its own (`docs/performance.md`: a new case belongs in an
//! example of its own).
//!
//! | case | what runs |
//! |---|---|
//! | `none` | nothing: the input is built and dropped |
//! | `cut` | 200 000 lines `station12;345\n`, the 1BRC line: `until(";" \| "\n") ";" => u64 "\n"` folded to a sum |
//! | `nocut` | the same lines and rule without the `=>` |

use std::hint::black_box;
use winnow::stream::LocatingSlice;
use winnow::Parser;
use winnow_grammar::{grammar, ParseContext, ParseInput};

pub const ROWS: usize = 200_000;

grammar! {
    grammar Esc {
        pub CUT -> u64 = s:fold(CUT_LINE, || 0u64, |a: u64, v: u64| a + v) -> { s }
        CUT_LINE -> u64 = until(";" | "\n") ";" => v:u64 "\n" -> { v }

        pub NOCUT -> u64 = s:fold(NOCUT_LINE, || 0u64, |a: u64, v: u64| a + v) -> { s }
        NOCUT_LINE -> u64 = until(";" | "\n") ";" v:u64 "\n" -> { v }
    }
}

fn main() {
    let rows = "station12;345\n".repeat(ROWS);
    let case = std::env::args().nth(1).unwrap_or_default();
    let mut input = ParseInput {
        input: LocatingSlice::new(black_box(rows.as_str())),
        state: ParseContext::<()>::default(),
    };
    let sum = match case.as_str() {
        "none" => 0,
        "cut" => Esc::parse_CUT()
            .parse_next(&mut input)
            .expect("the rows parse"),
        "nocut" => Esc::parse_NOCUT()
            .parse_next(&mut input)
            .expect("the rows parse"),
        other => panic!("unknown case {other:?}: none, cut or nocut"),
    };
    assert_eq!(sum, if case == "none" { 0 } else { 345 * ROWS as u64 });
    println!("{sum}");
}
