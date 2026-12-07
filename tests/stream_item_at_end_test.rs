//! An item of a `#[stream(each)]` fold that ends exactly where the input read
//! so far ends is handed to the caller before the next read (ADR 27 §3): a
//! literal, or a group or rule whose every alternative ends with one, looks
//! at nothing past where it stops, so its success does not depend on the end
//! of the window (`rt::edge_exact`). An item that ends with a parser that
//! could still take more - a number - waits for the read, as before.

use std::cell::Cell;
use std::io::Read;
use std::ops::ControlFlow;
use winnow_grammar::rt::Reading;
use winnow_grammar::{grammar, ParseContext};

grammar! {
    grammar Ev {
        #[stream(each)]
        pub events -> usize = n:fold(event, || 0usize, |n: usize, _e: String| n + 1) -> { n }
        event -> String = "[" w:until("]") "]" end -> { w.to_string() }
        end -> () = (";" | ".") -> { () }
    }
}

grammar! {
    grammar Num {
        #[stream(each)]
        pub nums -> usize = n:fold(num, || 0usize, |n: usize, _e: i64| n + 1) -> { n }
        num -> i64 = ";" v:i64 -> { v }
    }
}

/// Hands out one chunk a read, and notes how many items the caller had seen
/// when the second read came.
struct Chunks<'c> {
    chunks: Vec<&'static [u8]>,
    seen: &'c Cell<usize>,
    at_second: &'c Cell<Option<usize>>,
    reads: usize,
}

impl Read for Chunks<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.reads += 1;
        if self.reads == 2 {
            self.at_second.set(Some(self.seen.get()));
        }
        if self.chunks.is_empty() {
            return Ok(0);
        }
        let c = self.chunks.remove(0);
        buf[..c.len()].copy_from_slice(c);
        Ok(c.len())
    }
}

fn reader<'c>(
    chunks: Vec<&'static [u8]>,
    seen: &'c Cell<usize>,
    at: &'c Cell<Option<usize>>,
) -> Chunks<'c> {
    Chunks {
        chunks,
        seen,
        at_second: at,
        reads: 0,
    }
}

fn events(chunks: Vec<&'static [u8]>) -> (usize, Option<usize>) {
    let (seen, at) = (Cell::new(0), Cell::new(None));
    let r = Ev::parse_events_reader_each(
        reader(chunks, &seen, &at),
        &mut ParseContext::<()>::default(),
        Reading::default(),
        |_e: &String| {
            seen.set(seen.get() + 1);
            ControlFlow::<()>::Continue(())
        },
    );
    (r.ok().map(|_| seen.get()).unwrap_or(usize::MAX), at.get())
}

fn nums(chunks: Vec<&'static [u8]>) -> (usize, Option<usize>) {
    let (seen, at) = (Cell::new(0), Cell::new(None));
    let r = Num::parse_nums_reader_each(
        reader(chunks, &seen, &at),
        &mut ParseContext::<()>::default(),
        Reading::default(),
        |_e: &i64| {
            seen.set(seen.get() + 1);
            ControlFlow::<()>::Continue(())
        },
    );
    (r.ok().map(|_| seen.get()).unwrap_or(usize::MAX), at.get())
}

#[test]
fn an_item_ending_in_a_literal_at_the_end_is_taken_before_the_read() {
    assert_eq!(events(vec![b"[one];", b"[two];"]), (2, Some(1)));
    assert_eq!(events(vec![b"[one].", b"[two]."]), (2, Some(1)));
    assert_eq!(events(vec![b"[one];[", b"two];"]), (2, Some(1)));
}

#[test]
fn an_item_that_could_take_more_waits_for_the_read() {
    // `;12` may go on as `;123`: the item is taken only after the read.
    assert_eq!(nums(vec![b";12", b"3;4"]), (2, Some(0)));
}
