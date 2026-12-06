//! Runs of fixed-shape elements matched by index (ADR 24 §8), each run at
//! most a few bytes wide, so that it reads the input's first bytes as an
//! array (§8e).
//!
//! An example of its own (`docs/performance.md`: a new case belongs in an
//! example of its own).
//!
//! | case | what runs |
//! |---|---|
//! | `none` | nothing: the inputs are built and dropped |
//! | `tenths` | 200 000 lines `station;-12.3\n`, the 1BRC line: a scan, then `";" => TENTHS "\n"` with `TENTHS` taken into the run (§8d) |
//! | `dates` | 200 000 lines `2026-12-06\n`: `dec<u16>(digit{4}) "-" dec<u8>(digit{2}) "-" dec<u8>(digit{2}) "\n"` |

use winnow::stream::LocatingSlice;
use winnow::Parser;
use winnow_grammar::{grammar, ParseContext, ParseInput};

pub const ROWS: usize = 200_000;

grammar! {
    grammar Fixed {
        pub LINES -> i64 = s:fold(LINE, || 0i64, |a: i64, v: i64| a + v) -> { s }
        LINE -> i64 = until(";" | "\n") ";" => t:TENTHS "\n" -> { t as i64 }
        TENTHS -> i32 =
            neg:"-"? w:dec<i32>(digit{1,2}) "." f:dec<i32>(digit{1}) -> {
                let v = w * 10 + f;
                if neg.is_some() { -v } else { v }
            }

        pub DATES -> u64 = s:fold(DATE, || 0u64, |a: u64, v: u64| a + v) -> { s }
        DATE -> u64 =
            y:dec<u16>(digit{4}) "-" m:dec<u8>(digit{2}) "-" d:dec<u8>(digit{2}) "\n" -> {
                y as u64 * 400 + m as u64 * 32 + d as u64
            }
    }
}

fn main() {
    let mut lines = String::new();
    let mut dates = String::new();
    for k in 0..ROWS {
        // -99.9 ..= 99.9, every width the field allows.
        let t = (k as i64 * 37) % 1999 - 999;
        let sign = if t < 0 { "-" } else { "" };
        lines.push_str(&format!(
            "station{};{sign}{}.{}\n",
            k % 13,
            t.abs() / 10,
            t.abs() % 10
        ));
        dates.push_str(&format!(
            "{:04}-{:02}-{:02}\n",
            1900 + k % 200,
            1 + k % 12,
            1 + k % 28
        ));
    }
    let case = std::env::args().nth(1).unwrap_or_default();
    let sum = match case.as_str() {
        "none" => 0i64,
        "tenths" => {
            let mut i = ParseInput {
                input: LocatingSlice::new(lines.as_str()),
                state: ParseContext::<()>::default(),
            };
            Fixed::parse_LINES().parse_next(&mut i).unwrap()
        }
        "dates" => {
            let mut i = ParseInput {
                input: LocatingSlice::new(dates.as_str()),
                state: ParseContext::<()>::default(),
            };
            i64::try_from(Fixed::parse_DATES().parse_next(&mut i).unwrap()).unwrap()
        }
        _ => {
            eprintln!("usage: fixed_profile none|tenths|dates");
            std::process::exit(2);
        }
    };
    println!("{sum}");
}
