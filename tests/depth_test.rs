//! `#[depth]` and the `parse_<rule>_…_depth` entries (Nikaia #4794): a parse
//! with a limit on how deep its input nests.
//!
//! * a rule that reaches itself is one level each time it is entered,
//!   whichever rule of its cycle it is, and gives the level back when it is
//!   left, with a match, a failure or a backtrack; a rule that was only tried
//!   is none;
//! * one level more than the limit is an error where that level begins, the
//!   same in every `Diagnose` mode and from every entry;
//! * nothing goes on past it: no alternative, repetition or `recover(…)`;
//! * an entry without a limit does not count.

use std::future::Future;
use std::io::Read;
use std::ops::ControlFlow;
use std::pin::pin;
use std::task::{Context, Poll, Waker};
use winnow::stream::LocatingSlice;
use winnow::Parser;
use winnow_grammar::rt::{AsyncRefill, Parallelism, Reading};
use winnow_grammar::{grammar, Diagnose, ParseContext, ParseError, ParseInput};

grammar! {
    grammar Nest {
        // `list` and `item` reach each other; the value is the nesting. An
        // item's first alternative reads a whole list and may then fail.
        #[depth]
        pub list -> usize = "[" n:fold(item, || 0usize, |n: usize, i: usize| n.max(i)) "]" -> { n + 1 }
        item -> usize =
            n:list "!" -> { n }
            | n:list -> { n }
            | digit1 -> { 0 }

        // Items one after the other, each nesting by itself.
        #[stream(each, async)]
        #[depth]
        pub doc -> usize = n:fold(entry, || 0usize, |n: usize, i: usize| n.max(i)) -> { n }
        entry -> usize = n:list ";" -> { n }

        #[depth]
        pub lenient -> usize = xs:recover(entry, ";")* -> { xs.len() }

        #[depth]
        pub ahead -> usize =
            peek(list) n:list -> { n }
            | "[" until("]") "]" -> { 0 }

        // A left-recursive rule is a loop over what it has: a long sum is
        // not a deep one.
        #[depth]
        pub sum -> i64 =
            a:sum "+" b:atom -> { a + b }
            | a:atom -> { a }
        atom -> i64 = v:i64 -> { v } | "(" v:sum ")" -> { v }
    }
}

grammar! {
    grammar Lines {
        #[depth]
        pub FILE -> usize = n:par_fold(LINE, || 0usize, |n: usize, i: usize| n + i, |a: usize, b: usize| a + b) -> { n }
        #[frame(boundary = "\n")]
        LINE -> usize = n:NEST "\n" -> { n }
        NEST -> usize = "(" n:NEST ")" -> { n + 1 } | "x" -> { 0 }
    }
}

const MODES: [Diagnose; 4] = [
    Diagnose::Off,
    Diagnose::Replay,
    Diagnose::ReplayInPlace,
    Diagnose::Eager,
];

fn ctx(diagnose: Diagnose) -> ParseContext<()> {
    ParseContext {
        diagnose,
        ..Default::default()
    }
}

fn input(text: &str, diagnose: Diagnose) -> ParseInput<'_, ()> {
    ParseInput {
        input: LocatingSlice::new(text),
        state: ctx(diagnose),
    }
}

/// `n` lists, one in the other.
fn nested(n: usize) -> String {
    "[".repeat(n) + &"]".repeat(n)
}

/// `n` lists are `n` levels of `list` and the `n - 1` items between them. The
/// item tried in the innermost, and the list that item tries, are none.
fn levels(n: usize) -> usize {
    2 * n - 1
}

fn too_deep(e: &ParseError, limit: usize, at: usize) {
    assert_eq!(e.offset, at, "{e}");
    let text = e.to_string();
    let said =
        format!("nested more than {limit} levels deep, the limit that `depth: {limit}` sets");
    assert!(text.contains(&said), "{text}");
}

struct OneByOne<'d>(&'d [u8]);

impl Read for OneByOne<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = 1.min(buf.len()).min(self.0.len());
        buf[..n].copy_from_slice(&self.0[..n]);
        self.0 = &self.0[n..];
        Ok(n)
    }
}

impl AsyncRefill for OneByOne<'_> {
    async fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        Read::read(self, buf)
    }
}

/// The sources here are ready at once.
fn block_on<F: Future>(f: F) -> F::Output {
    match pin!(f).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(v) => v,
        Poll::Pending => unreachable!("a source that is ready"),
    }
}

#[test]
fn the_level_past_the_limit_is_an_error_where_it_begins() {
    let text = nested(10);
    for mode in MODES {
        let ok = Nest::parse_list_depth(levels(10)).parse(input(&text, mode));
        assert_eq!(ok.unwrap(), 10);
        let e = Nest::parse_list_depth(18)
            .parse(input(&text, mode))
            .unwrap_err()
            .into_inner();
        if mode != Diagnose::Off {
            // The tenth list begins at the tenth bracket.
            too_deep(&e, 18, 9);
        }
    }
}

#[test]
fn the_position_is_past_the_space_before_the_level() {
    let e = Nest::parse_list_depth(2)
        .parse(input("[   [ ] ]", Diagnose::Replay))
        .unwrap_err()
        .into_inner();
    too_deep(&e, 2, 4);
}

#[test]
fn a_level_is_given_back_however_it_is_left() {
    // Each inner list is read twice, the first alternative failing after it.
    let text = format!("[{}]", "[[1] 2]".repeat(50));
    for mode in MODES {
        let n = Nest::parse_list_depth(6).parse(input(&text, mode));
        assert_eq!(n.unwrap(), 3);
        assert!(Nest::parse_list_depth(5).parse(input(&text, mode)).is_err());
    }
}

#[test]
fn a_long_sum_is_not_a_deep_one() {
    let text = format!("1{}", "+1".repeat(5000));
    let n = Nest::parse_sum_depth(2).parse(input(&text, Diagnose::Replay));
    assert_eq!(n.unwrap(), 5001);
    let deep = |limit| {
        Nest::parse_sum_depth(limit)
            .parse(input("((1))", Diagnose::Replay))
            .map_err(|e| e.into_inner())
    };
    assert_eq!(deep(6).unwrap(), 1);
    too_deep(&deep(5).unwrap_err(), 5, 2);
}

#[test]
fn nothing_goes_on_past_it() {
    let text = format!("[1]; {}; [2];", nested(5));
    let lists = nested(5);
    for mode in [Diagnose::Replay, Diagnose::ReplayInPlace, Diagnose::Eager] {
        let e = Nest::parse_lenient_depth(3)
            .parse(input(&text, mode))
            .unwrap_err()
            .into_inner();
        too_deep(&e, 3, 7);
        let e = Nest::parse_ahead_depth(3)
            .parse(input(&lists, mode))
            .unwrap_err()
            .into_inner();
        too_deep(&e, 3, 2);
    }
    // What fails without nesting too deep is recovered from as ever.
    let n = Nest::parse_lenient_depth(3).parse(input("[1]; [x]; [2];", Diagnose::Replay));
    assert_eq!(n.unwrap(), 3);
}

#[test]
fn a_stream_counts_from_each_item() {
    let good = format!("{};", nested(4)).repeat(40);
    let bad = format!("{good}{};", nested(5));
    // The fourth list holds an item, the eighth level.
    let at = good.len() + 4;
    let limit = levels(4);
    let small = Reading::new(16, 256);
    for mode in MODES {
        let answers = |text: &str| {
            let each = |n: &mut usize| {
                *n += 1;
                ControlFlow::<()>::Continue(())
            };
            let whole = |r: Result<ControlFlow<(), usize>, ParseError>| {
                r.map(|f| match f {
                    ControlFlow::Continue(n) => n,
                    ControlFlow::Break(()) => unreachable!(),
                })
            };
            let bytes = text.as_bytes();
            let (mut a, mut b, mut c, mut d, mut e) = (0, 0, 0, 0, 0);
            let all = [
                Nest::parse_doc_depth(limit)
                    .parse(input(text, mode))
                    .map_err(|e| e.into_inner()),
                Nest::parse_doc_reader_depth(OneByOne(bytes), &mut ctx(mode), limit, small),
                block_on(Nest::parse_doc_reader_async_depth(
                    OneByOne(bytes),
                    &mut ctx(mode),
                    limit,
                    small,
                )),
                whole(block_on(Nest::parse_doc_reader_each_async_depth(
                    OneByOne(bytes),
                    &mut ctx(mode),
                    limit,
                    small,
                    |_| each(&mut e),
                ))),
                Nest::parse_doc_slice_depth(bytes, &mut ctx(mode), limit),
                Nest::parse_doc_str_depth(text, &mut ctx(mode), limit),
                whole(Nest::parse_doc_reader_each_depth(
                    OneByOne(bytes),
                    &mut ctx(mode),
                    limit,
                    small,
                    |_| each(&mut a),
                )),
                whole(Nest::parse_doc_slice_each_depth(
                    bytes,
                    &mut ctx(mode),
                    limit,
                    |_| each(&mut b),
                )),
                whole(Nest::parse_doc_str_each_depth(
                    text,
                    &mut ctx(mode),
                    limit,
                    |_| each(&mut c),
                )),
                whole(Nest::parse_doc_reader_each_held_depth(
                    bytes,
                    &mut ctx(mode),
                    limit,
                    small,
                    |_, _| each(&mut d),
                )),
            ];
            assert_eq!([a, b, c, d, e], [40; 5]);
            all
        };
        for ok in answers(&good) {
            assert_eq!(ok.unwrap(), 4);
        }
        for (i, e) in answers(&bad).into_iter().enumerate() {
            let e = e.unwrap_err();
            if mode != Diagnose::Off {
                assert_eq!(e.offset, at, "entry {i}, {mode:?}: {e}");
                too_deep(&e, limit, at);
            }
        }
    }
}

#[test]
fn a_piece_counts_from_its_start() {
    let line = |n: usize| "(".repeat(n) + "x" + &")".repeat(n) + "\n";
    let good = line(3).repeat(20);
    let bad = format!("{good}{}{good}", line(4));
    for how in [Parallelism::Off, Parallelism::Pieces(4)] {
        let run = |text: &str| Lines::parse_FILE_pieces_depth(text, &ctx(Diagnose::Replay), 4, how);
        assert_eq!(run(&good).unwrap(), 60);
        too_deep(&run(&bad).unwrap_err(), 4, good.len() + 4);
        let read = |text: &str| {
            Lines::parse_FILE_reader_depth(
                text.as_bytes(),
                &ctx(Diagnose::Replay),
                4,
                how,
                Reading::new(32, 256),
            )
        };
        assert_eq!(read(&good).unwrap(), 60);
        too_deep(&read(&bad).unwrap_err(), 4, good.len() + 4);
    }
    let whole = Lines::parse_FILE_depth(4).parse(input(&bad, Diagnose::Replay));
    too_deep(&whole.unwrap_err().into_inner(), 4, good.len() + 4);
}

#[test]
fn a_parse_without_a_limit_does_not_count() {
    let text = nested(10);
    let mut context = ctx(Diagnose::Replay);
    let doc = format!("{text};");
    assert!(Nest::parse_doc_str_depth(&doc, &mut context, 3).is_err());
    // The same context again, by an entry without one.
    assert_eq!(Nest::parse_doc_str(&doc, &mut context).unwrap(), 10);
    assert_eq!(
        Nest::parse_list()
            .parse(input(&text, Diagnose::Replay))
            .unwrap(),
        10
    );
}
