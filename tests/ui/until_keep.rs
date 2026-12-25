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

// A cut in the rule of the `until` does not hold for its caller: after
// `HEAD` returned, `"!"` fails and `LINE` goes back to its second
// alternative, which reads the line without what `HEAD` dropped.
grammar! {
    grammar Caller {
        #[stream]
        pub file -> usize = n:fold(LINE, || 0usize, |n: usize, _l: ()| n + 1) -> { n }
        LINE -> () = HEAD "!" "\n" -> { () } | until("\n") "\n" -> { () }
        HEAD -> () = "#" => until("\n"; keep: 4) -> { () }
    }
}

// A cut before a `?` does not hold inside it: the `?` catches the failure of
// `"!"` and goes back to before the `until`.
grammar! {
    grammar Inside {
        #[stream]
        pub file -> usize = n:fold(LINE, || 0usize, |n: usize, _l: ()| n + 1) -> { n }
        LINE -> () = "#" => (until("\n"; keep: 4) "!")? until("\n") "\n" -> { () }
    }
}

// A lookahead goes back by design.
grammar! {
    grammar Look {
        #[stream]
        pub file -> usize = n:fold(LINE, || 0usize, |n: usize, _l: ()| n + 1) -> { n }
        LINE -> () = "#" => peek(until("\n"; keep: 4)) until("\n") "\n" -> { () }
    }
}

// A cut inside `recover` commits within the recovered rule: the skip to the
// synchronization point starts where the rule did, before the `until`.
grammar! {
    grammar Skip {
        #[stream]
        pub file -> usize = n:fold(ITEM, || 0usize, |n: usize, _l: ()| n + 1) -> { n }
        ITEM -> () = recover(LINE, "\n") -> { () }
        LINE -> () = "#" => until("!"; keep: 4) "!" "\n" -> { () }
    }
}

// `keep: 0` keeps nothing.
grammar! {
    grammar Zero {
        pub A -> &'a str = h:text(until(";"; keep: 0)) ";" -> { h }
    }
}

fn main() {}
