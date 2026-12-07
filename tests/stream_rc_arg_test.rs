//! A plain `#[stream]` asks nothing of the arguments on its path: an `Rc`
//! argument compiles and parses. Only `#[stream(async)]`, whose futures are
//! `Send`, needs them `Send`.

use std::rc::Rc;
use winnow_grammar::{grammar, ParseContext};

grammar! {
    grammar P {
        #[stream]
        pub doc -> usize = "[" body:items(k = Rc::new(1usize)) "]" -> { body }
        items(k: Rc<usize>) -> usize = n:fold(more(k = k.clone()), || 0usize, |n: usize, v: usize| n + v) -> { n }
        more(k: Rc<usize>) -> usize = "x" -> { *k }
    }
}

#[test]
fn a_plain_stream_rule_takes_an_rc_argument() {
    let mut c: ParseContext<()> = Default::default();
    assert_eq!(P::parse_doc_str("[xx]", &mut c).unwrap(), 2);
    let mut c: ParseContext<()> = Default::default();
    let reading = winnow_grammar::rt::Reading::default();
    assert_eq!(
        P::parse_doc_reader(&b"[xxx]"[..], &mut c, reading).unwrap(),
        3
    );
}
