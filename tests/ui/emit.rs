// An emit of another type than the items of `each` does not compile
// (ADR 28): the sink is typed by the items.
use winnow_grammar::grammar;

grammar! {
    grammar Wrong {
        #[stream(each)]
        pub doc -> usize =
            n:fold(entry, || 0usize, |n: usize, _e: String| n + 1) eof -> { n }
        entry -> String = v:i64 ";" -> { _state.emit(v); v.to_string() }
    }
}

fn main() {}
