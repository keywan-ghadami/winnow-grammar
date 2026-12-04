//! Alternatives that fail at their first byte, in the parse in memory, for
//! callgrind: 16 666 rounds of 13 values - eight words, four quoted strings
//! (`'single'` or `"double"`) and a list of three. `value` tries the two
//! quoted alternatives first, so for every word and every list both fail at
//! their opening quote. Every rule yields a [`Value`] of 120 bytes, as the
//! nodes of a document tree do. What a rule that does not apply costs in the
//! fast pass is what this measures: its error, not its whole result (#52).
//! The list rule calls `value` again, so the rules stay functions of their
//! own and are not inlined into one loop. `plain` and `dual` set the same
//! rules side by side in a grammar without and with a `#[stream]` rule,
//! whose rules are generic over the context.
//!
//! | case | what runs |
//! |---|---|
//! | `none` | nothing: the input is built and dropped |
//! | `plain` | the values in memory, in a grammar without `#[stream]` |
//! | `dual` | the same rules in memory, in a grammar with a `#[stream]` rule |

use winnow::stream::LocatingSlice;
use winnow::Parser;
use winnow_grammar::{grammar, ParseContext, ParseInput};

pub const N: usize = 200_000;

/// A value as a document tree holds it: where it is, how it was written,
/// its text, and room for what a tree adds (an anchor, a tag) - 120 bytes,
/// so that writing it whole costs what it costs a real tree.
#[derive(Debug, Clone, Copy)]
pub struct Value<'a> {
    pub start: usize,
    pub end: usize,
    pub style: u8,
    pub text: &'a str,
    pub raw: &'a str,
    pub line: u64,
    pub column: u64,
    pub anchor: Option<&'a str>,
    pub tag: Option<&'a str>,
    pub depth: u64,
    pub flags: [u8; 8],
}

impl<'a> Value<'a> {
    fn new(style: u8, text: &'a str, start: usize, end: usize) -> Self {
        Value {
            start,
            end,
            style,
            text,
            raw: text,
            line: 0,
            column: 0,
            anchor: None,
            tag: None,
            depth: 0,
            flags: [0; 8],
        }
    }
}

const _: () = assert!(std::mem::size_of::<Value<'static>>() == 120);

grammar! {
    grammar Plain {
        use super::Value;

        pub values -> usize = n:fold(value, || 0usize, |n: usize, v: Value<'_>| n + v.text.len() + v.style as usize) -> { n }
        value -> Value<'a> = v:single -> { v } | v:double -> { v } | v:list -> { v } | v:word -> { v }
        list -> Value<'a> = "[" n:fold(value, || 0usize, |n: usize, v: Value<'_>| n + v.text.len()) "]" @ at -> { Value::new(3, "", at.start, at.start + n) }
        single -> Value<'a> = "'" t:until("'") "'" @ at -> { Value::new(1, t, at.start, at.end) }
        double -> Value<'a> = "\"" t:until("\"") "\"" @ at -> { Value::new(2, t, at.start, at.end) }
        word -> Value<'a> = t:ident_text @ at -> { Value::new(0, t, at.start, at.end) }
        ident_text -> &'a str = w:raw_ident -> { w }
    }
}

grammar! {
    grammar Dual {
        use super::Value;

        pub values -> usize = n:fold(value, || 0usize, |n: usize, v: Value<'_>| n + v.text.len() + v.style as usize) -> { n }
        value -> Value<'a> = v:single -> { v } | v:double -> { v } | v:list -> { v } | v:word -> { v }
        list -> Value<'a> = "[" n:fold(value, || 0usize, |n: usize, v: Value<'_>| n + v.text.len()) "]" @ at -> { Value::new(3, "", at.start, at.start + n) }
        single -> Value<'a> = "'" t:until("'") "'" @ at -> { Value::new(1, t, at.start, at.end) }
        double -> Value<'a> = "\"" t:until("\"") "\"" @ at -> { Value::new(2, t, at.start, at.end) }
        word -> Value<'a> = t:ident_text @ at -> { Value::new(0, t, at.start, at.end) }
        ident_text -> &'a str = w:raw_ident -> { w }

        #[stream]
        pub streamed -> usize = n:fold(value, || 0usize, |n: usize, v: Value<'_>| n + v.text.len() + v.style as usize) -> { n }
    }
}

fn main() {
    // Thirteen values a round: a list (a word and both kinds of string),
    // seven words more, one single-quoted and one double-quoted string.
    let text = "[alpha 'beta' \"gamma\"] delta epsilon zeta 'eta' theta \"iota\" kappa lambda mu "
        .repeat(N / 12);
    let case = std::env::args().nth(1).unwrap_or_default();
    let mut i = ParseInput {
        input: LocatingSlice::new(text.as_str()),
        state: ParseContext::<()>::default(),
    };
    let n = match case.as_str() {
        "none" => 0,
        "plain" => Plain::parse_values().parse_next(&mut i).unwrap(),
        "dual" => Dual::parse_values().parse_next(&mut i).unwrap(),
        _ => {
            eprintln!("usage: alt_profile none|plain|dual");
            std::process::exit(2);
        }
    };
    println!("{n}");
}
