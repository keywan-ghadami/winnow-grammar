//! A stream parse of `n` bytes writes `O(n)` bytes of buffer, not the
//! block size (Nikaia issue 3456): a `std::io::Read` may only be handed
//! initialised bytes, so the room a read is handed is zeroed first, and it
//! is handed only as much as has been read so far - 4 KiB at first - up to
//! the block.
//!
//! Checked here for the blocking `_reader_each`, the held
//! `_reader_each_held` and the task's `_reader_each_async`, with the
//! default block of 1 MiB:
//!
//! * a short input is never handed more than the first room;
//! * an input many times the first room, read in pieces of 1460 bytes that
//!   cross each growth of the room, parses to what the `&str` parse gives,
//!   and the room handed grows past the first room but stays within
//!   sixteen times what has been read.

use std::cell::Cell;
use std::future::Future;
use std::io::Read;
use std::ops::ControlFlow;
use std::pin::pin;
use std::task::{Context, Poll, Waker};
use winnow_grammar::rt::{AsyncRefill, Reading};
use winnow_grammar::{grammar, ParseContext, ParseError};

grammar! {
    grammar Pairs {
        #[stream(each, async)]
        pub doc -> usize =
            n:fold(pair, || 0usize, |n: usize, _p: (&str, i64)| n + 1) -> { n }
        pair -> (&'a str, i64) = k:raw_ident "=" v:i64 ";" -> { (k, v) }
    }
}

/// The room the first reads are handed, as `rt::reader` sets it.
const FIRST_ROOM: usize = 4096;
const GROWTH: usize = 16;

/// At most `step` bytes a read; records the largest room handed, and the
/// largest handed past sixteen times what had been read (0 if none was).
struct Recorded<'d> {
    rest: &'d [u8],
    step: usize,
    read: usize,
    largest: &'d Cell<usize>,
    past: &'d Cell<usize>,
}

impl<'d> Recorded<'d> {
    fn new(input: &'d str, step: usize, largest: &'d Cell<usize>, past: &'d Cell<usize>) -> Self {
        Recorded {
            rest: input.as_bytes(),
            step,
            read: 0,
            largest,
            past,
        }
    }

    fn take(&mut self, buf: &mut [u8]) -> usize {
        self.largest.set(self.largest.get().max(buf.len()));
        if buf.len() > (GROWTH * self.read).max(FIRST_ROOM) {
            self.past.set(self.past.get().max(buf.len()));
        }
        let n = self.step.min(buf.len()).min(self.rest.len());
        buf[..n].copy_from_slice(&self.rest[..n]);
        self.rest = &self.rest[n..];
        self.read += n;
        n
    }
}

impl Read for Recorded<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        Ok(self.take(buf))
    }
}

impl AsyncRefill for Recorded<'_> {
    async fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        Ok(self.take(buf))
    }
}

/// Polls `f` until it is ready; the source here never returns `Pending`.
fn block_on<F: Future>(f: F) -> F::Output {
    let mut f = pin!(f);
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
    }
}

/// `n` pairs.
fn pairs(n: usize) -> String {
    (0..n).map(|i| format!("key{i}={};", i * 7)).collect()
}

type Seen = Vec<(String, i64)>;
type Answer = Result<ControlFlow<(), usize>, ParseError>;

#[derive(Clone, Copy, Debug)]
enum Path {
    Blocking,
    Held,
    Async,
}

/// The parse of `input` along `path`, read `step` bytes at a time: its
/// answer, the pairs seen, the largest room handed and the largest handed
/// past sixteen times what had been read.
fn parse(path: Path, input: &str, step: usize) -> (Answer, Seen, usize, usize) {
    let (largest, past) = (Cell::new(0), Cell::new(0));
    let src = Recorded::new(input, step, &largest, &past);
    let mut ctx = ParseContext::<()>::default();
    let mut seen = Vec::new();
    let r = match path {
        Path::Blocking => {
            Pairs::parse_doc_reader_each(src, &mut ctx, Reading::default(), |p: &(&str, i64)| {
                seen.push((p.0.to_string(), p.1));
                ControlFlow::Continue(())
            })
        }
        // Nothing kept: the pool's buffers are reused, as a parse that
        // lets its items go reuses them.
        Path::Held => Pairs::parse_doc_reader_each_held(
            src,
            &mut ctx,
            Reading::default(),
            |p: &(&str, i64), _hold| {
                seen.push((p.0.to_string(), p.1));
                ControlFlow::Continue(())
            },
        ),
        Path::Async => block_on(Pairs::parse_doc_reader_each_async(
            src,
            &mut ctx,
            Reading::default(),
            |p: &(&str, i64)| {
                seen.push((p.0.to_string(), p.1));
                ControlFlow::Continue(())
            },
        )),
    };
    (r, seen, largest.get(), past.get())
}

fn expected(input: &str) -> (usize, Seen) {
    let seen = input
        .split_terminator(';')
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap();
            (k.to_string(), v.parse().unwrap())
        })
        .collect::<Seen>();
    let n = Pairs::parse_doc_str(input, &mut ParseContext::<()>::default()).unwrap();
    assert_eq!(n, seen.len());
    (n, seen)
}

const PATHS: [Path; 3] = [Path::Blocking, Path::Held, Path::Async];

#[test]
fn a_short_input_is_handed_no_more_than_the_first_room() {
    let input = pairs(12);
    assert!(input.len() < 200);
    let (n, want) = expected(&input);
    for path in PATHS {
        for step in [1, 1460] {
            let (r, seen, largest, _) = parse(path, &input, step);
            assert_eq!(r.unwrap(), ControlFlow::Continue(n), "{path:?} {step}");
            assert_eq!(seen, want, "{path:?} {step}");
            assert!(
                largest <= FIRST_ROOM,
                "{path:?} {step}: handed {largest} bytes for {}",
                input.len()
            );
        }
    }
}

#[test]
fn a_long_input_read_across_each_growth_of_the_room_agrees_with_the_str_parse() {
    // About 100 KiB: the room grows from 4 KiB several times over.
    let input = pairs(8000);
    assert!(input.len() > 24 * FIRST_ROOM);
    let (n, want) = expected(&input);
    for path in PATHS {
        for step in [1460, 4095, 4097, 1 << 20] {
            let (r, seen, largest, past) = parse(path, &input, step);
            assert_eq!(r.unwrap(), ControlFlow::Continue(n), "{path:?} {step}");
            assert_eq!(seen, want, "{path:?} {step}");
            assert!(largest > FIRST_ROOM, "{path:?} {step}: the room never grew");
            assert_eq!(
                past, 0,
                "{path:?} {step}: a room past sixteen times what was read"
            );
        }
    }
}
