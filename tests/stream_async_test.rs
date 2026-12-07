//! `parse_<rule>_reader_async` and `parse_<rule>_reader_each_async` (Nikaia
//! issue 3431): the stream parsed from an [`AsyncRefill`] in a task, with no
//! thread. Only the read is awaited; a step that needs bytes that have not
//! arrived stops, and is parsed again after the read.
//!
//! The property checked is the reader's: **the answer is the parse of the
//! `&str`** - the value, or the error at the same offset with the same
//! message - however the input is cut into pieces: inside a token, exactly
//! where a rule ends, a byte at a time. And it is the blocking reader's
//! answer for the same pieces, error for error.
//!
//! The futures are driven by a `block_on` written here, with a waker that
//! does nothing: every source returns `Pending` once before each piece, as
//! a socket that has nothing yet does.

use std::cell::Cell;
use std::future::Future;
use std::io::Read;
use std::ops::ControlFlow;
use std::pin::{pin, Pin};
use std::task::{Context, Poll, Waker};
use winnow_grammar::rt::{AsyncRefill, Reading};
use winnow_grammar::{grammar, Diagnose, ParseContext, ParseError};

// --- The driver --------------------------------------------------------------

/// Polls `f` until it is ready, with a waker that does nothing: the sources
/// here are ready on the next poll whenever they are not on this one.
fn block_on<F: Future>(f: F) -> F::Output {
    let mut f = pin!(f);
    let mut cx = Context::from_waker(Waker::noop());
    let mut polls = 0usize;
    loop {
        if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
        polls += 1;
        assert!(polls < 1 << 24, "the future never finishes");
    }
}

/// `Pending` once, then ready: what a read of a socket with nothing in it
/// yet looks like to the task.
struct YieldOnce(bool);

impl Future for YieldOnce {
    type Output = ();
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if self.0 {
            Poll::Ready(())
        } else {
            self.0 = true;
            cx.waker().wake_by_ref();
            Poll::Pending
        }
    }
}

// --- The sources -------------------------------------------------------------

/// The input in the pieces given; a read hands out at most the rest of the
/// piece it is in, after a `Pending`. `fail_at`: the read at that offset
/// fails instead.
struct Pieces<'d> {
    pieces: Vec<&'d [u8]>,
    at: usize,
    offset: usize,
    fail_at: Option<usize>,
    reads: &'d Cell<usize>,
}

impl<'d> Pieces<'d> {
    fn new(pieces: Vec<&'d [u8]>, reads: &'d Cell<usize>) -> Self {
        Pieces {
            pieces,
            at: 0,
            offset: 0,
            fail_at: None,
            reads,
        }
    }

    fn take(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        while self.at < self.pieces.len() && self.pieces[self.at].is_empty() {
            self.at += 1;
        }
        if self.fail_at == Some(self.offset) {
            return Err(std::io::Error::other("the line went down"));
        }
        let Some(piece) = self.pieces.get_mut(self.at) else {
            return Ok(0);
        };
        let mut n = piece.len().min(buf.len());
        if let Some(f) = self.fail_at.filter(|&f| f > self.offset) {
            n = n.min(f - self.offset);
        }
        buf[..n].copy_from_slice(&piece[..n]);
        *piece = &piece[n..];
        self.offset += n;
        self.reads.set(self.reads.get() + n);
        Ok(n)
    }
}

impl AsyncRefill for Pieces<'_> {
    async fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        YieldOnce(false).await;
        self.take(buf)
    }
}

/// The same pieces, for the blocking reader.
impl Read for Pieces<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.take(buf)
    }
}

/// The ways of cutting `input` checked: whole, a byte at a time, in two at
/// every offset, and in three at every pair of offsets for short inputs.
fn cuts(input: &str) -> Vec<Vec<&[u8]>> {
    let b = input.as_bytes();
    let mut out = vec![vec![b], b.chunks(1).collect()];
    for i in 0..=b.len() {
        out.push(vec![&b[..i], &b[i..]]);
    }
    if b.len() <= 24 {
        for i in 0..=b.len() {
            for j in i..=b.len() {
                out.push(vec![&b[..i], &b[i..j], &b[j..]]);
            }
        }
    }
    out
}

const MODES: [Diagnose; 4] = [
    Diagnose::Off,
    Diagnose::Replay,
    Diagnose::ReplayInPlace,
    Diagnose::Eager,
];
const READINGS: [Reading; 3] = [
    Reading::new(1, 1 << 20),
    Reading::new(3, 1 << 20),
    Reading::new(1 << 16, 1 << 20),
];

fn ctx(diagnose: Diagnose) -> ParseContext<()> {
    ParseContext {
        diagnose,
        ..Default::default()
    }
}

/// `got` is `want`: the same value, or an error at the same offset with the
/// same message.
fn agree<T: PartialEq + std::fmt::Debug>(
    what: &str,
    want: &Result<T, ParseError>,
    got: &Result<T, ParseError>,
) {
    match (want, got) {
        (Ok(a), Ok(b)) => assert_eq!(a, b, "{what}"),
        (Err(a), Err(b)) => {
            assert_eq!(a.offset, b.offset, "{what}:\n want {a:?}\n got  {b:?}");
            assert_eq!(a.to_string(), b.to_string(), "{what}: messages");
        }
        _ => panic!("{what}:\n want {want:?}\n got  {got:?}"),
    }
}

// --- Tokens of every kind, cut anywhere ----------------------------------------

grammar! {
    grammar Leaves {
        #[stream(async)]
        pub file -> Vec<String> =
            "<" items:fold(item, Vec::new, |mut v: Vec<String>, i: String| { v.push(i); v }) ">"
            -> { items }

        item -> String =
            "abc" -> { "abc".into() }
          | "ab" "!" -> { "ab!".into() }
          | "let" n:raw_ident -> { format!("let {n}") }
          | f:f64 "f" -> { format!("{f}f") }
          | n:i64 -> { n.to_string() }
          | s:string -> { format!("{s:?}") }
          | b:bool -> { b.to_string() }
          | "#" t:until(line_ending) line_ending -> { format!("#{t}") }
          | "{" n:count("x") "}" -> { format!("{n}x") }
          | "@" peek("@@") "@@" -> { "@".into() }
    }
}

fn leaves_check(input: &str) {
    for diagnose in MODES {
        let want = Leaves::parse_file_str(input, &mut ctx(diagnose));
        for reading in READINGS {
            for cut in cuts(input) {
                let what = format!("{input:?} cut {cut:?}, {diagnose:?}, {reading:?}");
                let reads = Cell::new(0);
                let blocking = Leaves::parse_file_reader(
                    Pieces::new(cut.clone(), &reads),
                    &mut ctx(diagnose),
                    reading,
                );
                let got = block_on(Leaves::parse_file_reader_async(
                    Pieces::new(cut, &reads),
                    &mut ctx(diagnose),
                    reading,
                ));
                agree(&what, &want, &got);
                agree(&what, &blocking, &got);
            }
        }
    }
}

#[test]
fn tokens_cut_anywhere_agree_with_the_str_parse() {
    for input in [
        "<>",
        "<abc>",
        "<ab!>",
        "<abc ab! let x 1.5f 12 -3>",
        "<\"s\\\"q\" true # c\n{xxx} @@@ >",
        "< 123456789 abc>",
        "<1.5e3f>",
    ] {
        leaves_check(input);
    }
}

#[test]
fn errors_cut_anywhere_agree_with_the_str_parse() {
    for input in [
        "",
        "<",
        "<ab",
        "<1.5",
        "<\"open",
        "<fals>",
        "<{xx>",
        "<@@>",
        "<abc> x",
        "<# no end>",
        "x",
    ] {
        leaves_check(input);
    }
}

// --- A prefix, a fold and a suffix; `each` and `Break` --------------------------

grammar! {
    grammar Docs {
        #[stream(each, async)]
        pub doc -> (String, usize) =
            "[" t:title ";" n:fold(entry, || 0usize, |n: usize, _e: (&str, i64)| n + 1) "]"
            -> { (t, n) }
        title -> String = s:raw_ident -> { s.to_string() }
        entry -> (&'a str, i64) = k:raw_ident "=" v:i64 ","? -> { (k, v) }
    }
}

type Seen = Vec<(String, i64)>;
type EachResult = Result<ControlFlow<usize, (String, usize)>, ParseError>;

fn docs_each_async(
    cut: Vec<&[u8]>,
    diagnose: Diagnose,
    reading: Reading,
    stop_at: Option<usize>,
) -> (EachResult, Seen) {
    let reads = Cell::new(0);
    let mut seen = Vec::new();
    let r = block_on(Docs::parse_doc_reader_each_async(
        Pieces::new(cut, &reads),
        &mut ctx(diagnose),
        reading,
        |e: &(&str, i64)| {
            seen.push((e.0.to_string(), e.1));
            match stop_at {
                Some(n) if seen.len() == n => ControlFlow::Break(n),
                _ => ControlFlow::Continue(()),
            }
        },
    ));
    (r, seen)
}

fn docs_each_blocking(
    cut: Vec<&[u8]>,
    diagnose: Diagnose,
    reading: Reading,
    stop_at: Option<usize>,
) -> (EachResult, Seen) {
    let reads = Cell::new(0);
    let mut seen = Vec::new();
    let r = Docs::parse_doc_reader_each(
        Pieces::new(cut, &reads),
        &mut ctx(diagnose),
        reading,
        |e: &(&str, i64)| {
            seen.push((e.0.to_string(), e.1));
            match stop_at {
                Some(n) if seen.len() == n => ControlFlow::Break(n),
                _ => ControlFlow::Continue(()),
            }
        },
    );
    (r, seen)
}

#[test]
fn a_prefix_a_fold_and_a_suffix_cut_anywhere() {
    for input in [
        "[t;]",
        "[title; a=1, b=2,c=3 ]",
        "[ t ; alpha = 10 , beta=-20]",
        "[t; a=1, b=]",
        "[t a=1]",
        "[t; a=1",
        "[t; a=1] x",
    ] {
        for diagnose in MODES {
            let want = Docs::parse_doc_str(input, &mut ctx(diagnose));
            for reading in READINGS {
                for cut in cuts(input) {
                    let what = format!("{input:?} cut {cut:?}, {diagnose:?}, {reading:?}");
                    let reads = Cell::new(0);
                    let got = block_on(Docs::parse_doc_reader_async(
                        Pieces::new(cut.clone(), &reads),
                        &mut ctx(diagnose),
                        reading,
                    ));
                    agree(&what, &want, &got);
                    let (each, seen) = docs_each_async(cut.clone(), diagnose, reading, None);
                    let (blocking, seen_blocking) =
                        docs_each_blocking(cut, diagnose, reading, None);
                    assert_eq!(seen, seen_blocking, "{what}: items seen");
                    let unwrap = |r: Result<ControlFlow<usize, (String, usize)>, ParseError>| {
                        r.map(|c| match c {
                            ControlFlow::Continue(v) => v,
                            ControlFlow::Break(_) => panic!("{what}: no break asked"),
                        })
                    };
                    agree(&what, &want, &unwrap(each));
                    agree(&what, &want, &unwrap(blocking));
                }
            }
        }
    }
}

#[test]
fn a_break_ends_the_parse_and_reads_no_further() {
    let input = "[t; a=1, b=2, c=3, d=4] !error after the end";
    for diagnose in MODES {
        for cut in cuts(input) {
            let what = format!("cut {cut:?}, {diagnose:?}");
            let (r, seen) = docs_each_async(cut.clone(), diagnose, READINGS[0], Some(2));
            assert!(matches!(r, Ok(ControlFlow::Break(2))), "{what}: {r:?}");
            let (b, seen_b) = docs_each_blocking(cut, diagnose, READINGS[0], Some(2));
            assert!(matches!(b, Ok(ControlFlow::Break(2))), "{what}: {b:?}");
            assert_eq!(seen, seen_b, "{what}");
            assert_eq!(seen, [("a".into(), 1), ("b".into(), 2)], "{what}");
        }
    }
}

// --- Bounds: too few items fail with what the next one expected -----------------

grammar! {
    grammar Bounds {
        #[stream(async)]
        pub bounded -> Vec<i64> =
            v:fold(item, Vec::new, |mut v: Vec<i64>, i: i64| { v.push(i); v },
                   sep = ",", min = 2, max = 3) ";"
            -> { v }
        item -> i64 = n:i64 -> { n }
    }
}

#[test]
fn bounds_cut_anywhere_agree_with_the_str_parse() {
    for input in [
        "1,2;", "1,2,3;", "1;", "1,2,3,4;", "12", "1,", "-", ";", "", "1,23",
    ] {
        for diagnose in MODES {
            let want = Bounds::parse_bounded_str(input, &mut ctx(diagnose));
            for reading in READINGS {
                for cut in cuts(input) {
                    let what = format!("{input:?} cut {cut:?}, {diagnose:?}, {reading:?}");
                    let reads = Cell::new(0);
                    let got = block_on(Bounds::parse_bounded_reader_async(
                        Pieces::new(cut, &reads),
                        &mut ctx(diagnose),
                        reading,
                    ));
                    agree(&what, &want, &got);
                }
            }
        }
    }
}

// --- What the read itself does --------------------------------------------------

#[test]
fn a_failed_read_fails_the_parse_as_the_blocking_reader_does() {
    let input = "<abc ab! let x 1.5f 12 -3>";
    for fail_at in 0..input.len() {
        for diagnose in MODES {
            let what = format!("read failing at {fail_at}, {diagnose:?}");
            let reads = Cell::new(0);
            let mut source = Pieces::new(input.as_bytes().chunks(2).collect(), &reads);
            source.fail_at = Some(fail_at);
            let got = block_on(Leaves::parse_file_reader_async(
                source,
                &mut ctx(diagnose),
                READINGS[0],
            ));
            let mut source = Pieces::new(input.as_bytes().chunks(2).collect(), &reads);
            source.fail_at = Some(fail_at);
            let want = Leaves::parse_file_reader(source, &mut ctx(diagnose), READINGS[0]);
            assert!(got.is_err(), "{what}: {got:?}");
            agree(&what, &want, &got);
        }
    }
}

#[test]
fn only_what_the_steps_need_is_read() {
    // A `Break` at the first item: the rest of a long input is never read,
    // and nothing is read ahead past the block the stream asks for.
    let mut input = String::from("[t; a=1,");
    for i in 0..10_000 {
        input.push_str(&format!(" k{i}={i},"));
    }
    input.push(']');
    let reads = Cell::new(0);
    let mut seen = 0;
    let r = block_on(Docs::parse_doc_reader_each_async(
        Pieces::new(input.as_bytes().chunks(7).collect(), &reads),
        &mut ctx(Diagnose::default()),
        Reading::new(64, 1 << 20),
        |_: &(&str, i64)| {
            seen += 1;
            ControlFlow::Break(())
        },
    ));
    assert!(matches!(r, Ok(ControlFlow::Break(()))), "{r:?}");
    assert_eq!(seen, 1);
    assert!(reads.get() < 256, "read {} bytes", reads.get());
}

#[test]
fn a_task_that_reads_a_byte_at_a_time_parses_a_long_input() {
    let mut input = String::from("[t;");
    for i in 0..2_000 {
        input.push_str(&format!(" k{i}={i},"));
    }
    input.push(']');
    let want = Docs::parse_doc_str(&input, &mut ctx(Diagnose::default()));
    let reads = Cell::new(0);
    let got = block_on(Docs::parse_doc_reader_async(
        Pieces::new(input.as_bytes().chunks(1).collect(), &reads),
        &mut ctx(Diagnose::default()),
        Reading::new(1, 1 << 20),
    ));
    agree("byte at a time", &want, &got);
    assert_eq!(got.unwrap().1, 2_000);
}

// --- Cuts whose scope spans steps --------------------------------------------

grammar! {
    grammar Cuts {
        #[stream(async)]
        pub far -> usize = _p:far_prefix n:fold(item, || 0usize, |n: usize, _i: ()| n + 1) eof -> { n }
        far_prefix -> () = ("!" "q" ";" "zz")? -> { () }
        item -> () = "!" => "q" "w" ";" -> { () }

        #[stream(async)]
        pub open -> usize = "%" _o:abc => n:fold(hash, || 0usize, |n: usize, _h: ()| n + 1) -> { n }
        abc -> () = ("#" "y" "c" | "@" "b" "c")? -> { () }
        hash -> () = "#" => "y" ";" -> { () }

        #[stream(async)]
        pub nest -> usize = "%" => n:lvl ";" -> { n }
        lvl -> usize = "(" _o:reach => n:fold(hash, || 0usize, |n: usize, _h: ()| n + 1) ")" -> { n }
        reach -> () = ("#" "y" ";" ")" "c")? -> { () }

        #[stream(async)]
        pub retry -> usize = n:fold(hash, || 0usize, |n: usize, _h: ()| n + 1) _s:bang -> { n }
        bang -> () = "!" => "a" "b" "c" "d" "e" "f" "g" "h" "i" "j" -> { () }
    }
}

/// The `&str` parse, the blocking reader and the async one of a rule of
/// `$g`, over every cut of every input.
macro_rules! check {
    ($g:ident :: $str:ident, $reader:ident, $async:ident, $inputs:expr) => {
        for input in $inputs {
            for diagnose in MODES {
                let want = $g::$str(input, &mut ctx(diagnose));
                for reading in READINGS {
                    for cut in cuts(input) {
                        let what = format!("{input:?} cut {cut:?}, {diagnose:?}, {reading:?}");
                        let reads = Cell::new(0);
                        let blocking = $g::$reader(
                            Pieces::new(cut.clone(), &reads),
                            &mut ctx(diagnose),
                            reading,
                        );
                        let got = block_on($g::$async(
                            Pieces::new(cut, &reads),
                            &mut ctx(diagnose),
                            reading,
                        ));
                        agree(&what, &want, &got);
                        agree(&what, &blocking, &got);
                    }
                }
            }
        }
    };
}

#[test]
fn cuts_that_span_steps_agree_with_the_str_parse() {
    check!(
        Cuts::parse_far_str,
        parse_far_reader,
        parse_far_reader_async,
        ["!q;", "!qw;!qw;", "!q;zz"]
    );
    check!(
        Cuts::parse_open_str,
        parse_open_reader,
        parse_open_reader_async,
        ["%#y!", "%@bX", "%#y;#y;", "%#yc#y;"]
    );
    check!(
        Cuts::parse_nest_str,
        parse_nest_reader,
        parse_nest_reader_async,
        ["%(#y;);", "%(#y;)X", "%(#y;"]
    );
    check!(
        Cuts::parse_retry_str,
        parse_retry_reader,
        parse_retry_reader_async,
        ["#y;#y;!abcdefghij", "#y;!abcdefgX", "!abc"]
    );
}

// --- Actions that shelve and emit ----------------------------------------------

pub fn upper(v: &str) -> String {
    v.to_uppercase()
}

grammar! {
    grammar Tags {
        use super::upper;

        // Each entry shelves its value made upper case and emits its words,
        // views of the shelved text; the rule's action emits `end`.
        #[stream(each, async)]
        pub doc -> usize =
            "%" n:fold(entry, || 0usize, |n: usize, _e: &str| n + 1) "."
            -> {
                if _state.shelve(String::from("end")).is_err() {
                    _state.emit("end");
                }
                n
            }
        pub entry -> &'a str = k:raw_ident "=" v:until(";") ";" -> {
            match _state.shelve(upper(v)) {
                Ok(text) => {
                    for w in text.split(' ') {
                        _state.emit(w);
                    }
                    text
                }
                Err(_) => k,
            }
        }
    }
}

#[test]
fn shelved_and_emitted_values_are_the_blocking_readers() {
    for input in [
        "% a=x y; bb=z;.",
        "% a=x y; bb=z",
        "%.",
        "% a=one two three;c=;.",
    ] {
        for diagnose in MODES {
            for reading in READINGS {
                for cut in cuts(input) {
                    let what = format!("{input:?} cut {cut:?}, {diagnose:?}, {reading:?}");
                    let reads = Cell::new(0);
                    let mut seen = Vec::new();
                    let got = block_on(Tags::parse_doc_reader_each_async(
                        Pieces::new(cut.clone(), &reads),
                        &mut ctx(diagnose),
                        reading,
                        |w: &&str| {
                            seen.push(w.to_string());
                            ControlFlow::<()>::Continue(())
                        },
                    ));
                    let mut seen_b = Vec::new();
                    let want = Tags::parse_doc_reader_each(
                        Pieces::new(cut, &reads),
                        &mut ctx(diagnose),
                        reading,
                        |w: &&str| {
                            seen_b.push(w.to_string());
                            ControlFlow::<()>::Continue(())
                        },
                    );
                    assert_eq!(seen, seen_b, "{what}: emitted");
                    agree(&what, &want, &got);
                }
            }
        }
    }
}

/// A source a multi-threaded executor can move: it owns its bytes.
struct Owned {
    pieces: Vec<Vec<u8>>,
}

impl AsyncRefill for Owned {
    async fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        YieldOnce(false).await;
        let Some(piece) = self.pieces.first_mut() else {
            return Ok(0);
        };
        let n = piece.len().min(buf.len());
        buf[..n].copy_from_slice(&piece[..n]);
        piece.drain(..n);
        if piece.is_empty() {
            self.pieces.remove(0);
        }
        Ok(n)
    }
}

fn assert_send<F: Future + Send>(f: F) -> F {
    f
}

/// The futures of the async entries are `Send` where the source, the
/// state, the parameters and `each` are: a task of a multi-threaded
/// executor may await them.
#[test]
fn an_async_parse_is_send_with_a_send_source() {
    let owned = |s: &str| Owned {
        pieces: s.as_bytes().chunks(3).map(<[u8]>::to_vec).collect(),
    };
    let mut c = ctx(Diagnose::Replay);
    let v = block_on(assert_send(Leaves::parse_file_reader_async(
        owned("<abc 1 \"x\">"),
        &mut c,
        Reading::default(),
    )));
    assert!(v.is_ok(), "{v:?}");
    let mut c = ctx(Diagnose::Replay);
    let mut seen = 0usize;
    let v = block_on(assert_send(Docs::parse_doc_reader_each_async(
        owned("[t; a=1, b=2]"),
        &mut c,
        Reading::default(),
        |_: &(&str, i64)| {
            seen += 1;
            ControlFlow::<()>::Continue(())
        },
    )));
    assert_eq!(v.unwrap(), ControlFlow::Continue(("t".to_string(), 2)));
    assert_eq!(seen, 2);
    let mut c = ctx(Diagnose::Replay);
    let v = block_on(assert_send(Cuts::parse_far_reader_async(
        owned("x"),
        &mut c,
        Reading::default(),
    )));
    assert!(v.is_err());
}
