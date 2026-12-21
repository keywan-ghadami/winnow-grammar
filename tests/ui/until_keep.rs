// `until(t; keep: n)` in a stream grammar without a cut does not compile
// (ADR 31): the stream drops the rest of a long field as it reads it, and
// the second alternative would read the first's field without those bytes.
use winnow_grammar::grammar;

grammar! {
    grammar Hazard {
        input bytes;
        #[stream]
        pub file -> usize = n:fold(I, || 0usize, |n: usize, _i: &[u8]| n + 1) -> { n }
        I -> &'a [u8] =
            h:bytes(until("\n"; keep: 2)) "\n" "!" -> { h }
          | t:bytes(until("\n")) "\n" -> { t }
    }
}

// `keep: 0` keeps nothing.
grammar! {
    grammar Zero {
        pub A -> &'a str = h:text(until(";"; keep: 0)) ";" -> { h }
    }
}

fn main() {}
