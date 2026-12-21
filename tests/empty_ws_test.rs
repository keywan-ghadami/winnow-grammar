//! A grammar whose `WS` matches nothing and does nothing generates no
//! trivia skip at all (Nikaia #4532). The claim is that nothing observable
//! changes: every rule below exists in two grammars, one whose `WS` the
//! generator recognises as empty (`WS = empty`) and one whose `WS` also
//! matches nothing but has a statement in its action, so that every skip is
//! still generated and called. Both are run on every string up to five
//! characters over an alphabet that holds every token and a blank, and
//! must agree on the value, on how much was consumed, and on the rendered
//! error - which is where a skip left out could show: an attempt that
//! failed where it began (`ParseContext::began`) ranks below one that got
//! somewhere.

use winnow::stream::{LocatingSlice, Stream};
use winnow::Parser;
use winnow_grammar::{grammar, ParseContext, ParseError, ParseInput};

macro_rules! twin {
    ($name:ident, $($ws:tt)*) => {
        grammar! {
            grammar $name {
                $($ws)*

                // A repetition and the token after it: a failed item one
                // token in must beat the `.`.
                pub items -> usize = xs:item* "." -> { xs.len() }
                item -> usize = "a" "b" -> { 2 } | "a" -> { 1 } | "(" n:inner ")" -> { n }
                inner -> usize = xs:item* -> { xs.len() }

                // A fold with a separator, a count, delimiters.
                pub listed -> usize =
                    n:fold(item, || 0usize, |n: usize, i: usize| n + i, sep = ",") ";" -> { n }
                pub counted -> usize = n:count("a") [ m:inner ] -> { n + m }

                // A commitment, alternatives, a label.
                pub committed -> usize = "c" => n:item "!" -> { n } | "d" n:item -> { n + 10 }
                pub named -> usize # "a name" = "c" "d" -> { 1 } | n:item ";" -> { n }

                // Left recursion.
                pub sum -> usize = s:sum "," n:item -> { s + n } | n:item -> { n }
            }
        }
    };
}

twin!(Empty, WS = empty);
twin!(Kept, WS -> () = empty -> { let _skipped = (); });

const ALPHABET: [char; 12] = ['a', 'b', '(', ')', '.', ',', ';', '[', ']', 'c', 'd', ' '];

fn run<'a, O, P>(mut p: P, input: &'a str) -> (Result<O, String>, usize)
where
    P: Parser<ParseInput<'a, ()>, O, ParseError>,
{
    let mut stream = ParseInput {
        input: LocatingSlice::new(input),
        state: ParseContext::<()>::default(),
    };
    let result = p.parse_next(&mut stream).map_err(|e| e.render(input));
    (result, input.len() - stream.eof_offset())
}

/// Every string of up to `len` characters over `alphabet`.
fn strings(len: usize) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut layer = vec![String::new()];
    for _ in 0..len {
        let next: Vec<String> = layer
            .iter()
            .flat_map(|s| {
                ALPHABET.iter().map(move |c| {
                    let mut t = s.clone();
                    t.push(*c);
                    t
                })
            })
            .collect();
        out.extend(next.iter().cloned());
        layer = next;
    }
    out
}

macro_rules! agree {
    ($rule:ident) => {
        let mut succeeded = 0;
        for s in strings(5) {
            let empty = run(Empty::$rule(), &s);
            let kept = run(Kept::$rule(), &s);
            assert_eq!(empty, kept, "{} disagrees on {s:?}", stringify!($rule));
            succeeded += usize::from(empty.0.is_ok());
        }
        // The inputs reach the rule's successes, not only its errors.
        assert!(succeeded > 0, "{} never succeeds", stringify!($rule));
    };
}

#[test]
fn a_repetition_and_what_follows_it_agree() {
    agree!(parse_items);
}

#[test]
fn a_fold_a_count_and_delimiters_agree() {
    agree!(parse_listed);
    agree!(parse_counted);
}

#[test]
fn a_commitment_alternatives_and_a_label_agree() {
    agree!(parse_committed);
    agree!(parse_named);
}

#[test]
fn left_recursion_agrees() {
    agree!(parse_sum);
}
