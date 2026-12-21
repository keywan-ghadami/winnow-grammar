//! `until(t; keep: n)` in a stream (ADR 31): the rest of a field the stream
//! has not read to its end is dropped as it arrives, so a field longer than
//! `max_frame` costs its head - the stream does not report "looked more
//! than", and the items after it are read and placed at their offsets in
//! the whole input.

use std::io::Read;
use winnow::stream::LocatingSlice;
use winnow::Parser;
use winnow_grammar::rt::Reading;
use winnow_grammar::{grammar, ParseBytes, ParseContext, ParseError, ParseInput};

/// A line of `len` bytes, then the lines of `tail`: generated as read, `step`
/// bytes at most per read, so that a test of a long line holds no copy of it.
struct Long {
    head: Vec<u8>,
    len: usize,
    tail: Vec<u8>,
    at: usize,
    step: usize,
}

impl Long {
    fn new(head: &[u8], len: usize, tail: &[u8], step: usize) -> Self {
        Long {
            head: head.to_vec(),
            len,
            tail: tail.to_vec(),
            at: 0,
            step,
        }
    }
    fn total(&self) -> usize {
        self.head.len() + self.len + self.tail.len()
    }
    fn byte(&self, i: usize) -> u8 {
        let h = self.head.len();
        if i < h {
            self.head[i]
        } else if i < h + self.len {
            b'a' + ((i - h) % 26) as u8
        } else {
            self.tail[i - h - self.len]
        }
    }
}

impl Read for Long {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.step.min(buf.len()).min(self.total() - self.at);
        for (k, b) in buf[..n].iter_mut().enumerate() {
            *b = self.byte(self.at + k);
        }
        self.at += n;
        Ok(n)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Line {
    Head(String),
    Word(String, std::ops::Range<usize>),
}

grammar! {
    grammar Lines {
        use super::Line;

        #[stream]
        pub file -> Vec<Line> =
            v:fold(LINE, Vec::new, |mut v: Vec<Line>, l: Line| { v.push(l); v }) -> { v }

        LINE -> Line =
            "#" => h:text(until(line_ending; keep: 8)) line_ending -> { Line::Head(h.to_string()) }
          | w:text(until(line_ending; max: 16)) @ s line_ending -> { Line::Word(w.to_string(), s) }
    }
}

grammar! {
    grammar Raw {
        input bytes;

        #[stream]
        pub file -> (usize, usize) =
            r:fold(LINE, || (0usize, 0usize), |(n, t): (usize, usize), h: &[u8]| (n + 1, t + h.len())) -> { r }

        LINE -> &'a [u8] = not(eof) h:bytes(until("\n"; keep: 3)) => "\n" -> { h }
    }
}

const FRAME: usize = 1 << 12;

fn reading() -> Reading {
    Reading::new(256, FRAME)
}

fn in_memory(r: &mut Long) -> Vec<u8> {
    let mut v = Vec::new();
    r.read_to_end(&mut v).unwrap();
    v
}

#[test]
fn a_line_longer_than_the_frame_yields_its_head_and_the_next_lines() {
    let tail = b"\nalpha\nbeta\n";
    for len in [0, 5, 100, FRAME * 3 + 17, 1 << 22] {
        for step in [1, 7, 4096] {
            if len > 1 << 16 && step < 4096 {
                continue;
            }
            let mut ctx = ParseContext::<()>::default();
            let got =
                Lines::parse_file_reader(Long::new(b"#", len, tail, step), &mut ctx, reading())
                    .unwrap_or_else(|e| panic!("len {len}, step {step}: {e:?}"));
            let head: String = (0..len.min(8))
                .map(|i| (b'a' + (i % 26) as u8) as char)
                .collect();
            let at = 1 + len + 1;
            assert_eq!(
                got,
                vec![
                    Line::Head(head),
                    Line::Word("alpha".into(), at..at + 5),
                    Line::Word("beta".into(), at + 6..at + 10),
                ],
                "len {len}, step {step}"
            );
            if len < 1 << 16 {
                // What memory says.
                let whole = in_memory(&mut Long::new(b"#", len, tail, step));
                let mem = Lines::parse_file().parse_next(&mut ParseInput {
                    input: LocatingSlice::new(std::str::from_utf8(&whole).unwrap()),
                    state: ParseContext::<()>::default(),
                });
                assert_eq!(mem.ok(), Some(got), "len {len}, step {step}");
            }
        }
    }
}

#[test]
fn a_carriage_return_before_the_newline_is_kept() {
    let mut ctx = ParseContext::<()>::default();
    let got = Lines::parse_file_reader(
        Long::new(b"#", FRAME * 2, b"\r\nab\r\n", 5),
        &mut ctx,
        reading(),
    )
    .unwrap();
    let at = 1 + FRAME * 2 + 2;
    assert_eq!(got[1], Line::Word("ab".into(), at..at + 2));
}

#[test]
fn a_dropped_byte_that_is_not_utf8_is_an_error_at_its_offset() {
    let mut line = vec![b'#'];
    line.extend(std::iter::repeat_n(b'x', FRAME * 2));
    let bad = line.len();
    line.push(0xff);
    line.extend(b"x\nab\n");
    let mut ctx = ParseContext::<()>::default();
    let e: ParseError =
        Lines::parse_file_reader(Long::new(&line, 0, b"", 64), &mut ctx, reading()).unwrap_err();
    assert_eq!(e.offset, bad, "{e:?}");
    assert_eq!(e.headline(), format!("invalid UTF-8 at byte {bad}: 0xff"));
}

#[test]
fn a_field_over_max_in_a_stream_falls_to_the_next_alternative() {
    // No `#`: the word is longer than 16, no alternative is left.
    let mut ctx = ParseContext::<()>::default();
    let e = Lines::parse_file_reader(Long::new(b"", 20, b"\n", 3), &mut ctx, reading());
    let whole = in_memory(&mut Long::new(b"", 20, b"\n", 3));
    let mem = Lines::parse_file().parse_next(&mut ParseInput {
        input: LocatingSlice::new(std::str::from_utf8(&whole).unwrap()),
        state: ParseContext::<()>::default(),
    });
    assert_eq!(
        e.as_ref().err().map(|e| e.offset),
        mem.as_ref().err().map(|e| e.offset)
    );
    assert!(e.is_err());
}

#[test]
fn bytes_drop_too() {
    let mut ctx = ParseContext::<()>::default();
    let got = Raw::parse_file_reader(
        Long::new(b"", 1 << 20, b"\nxy\nz\n", 4096),
        &mut ctx,
        reading(),
    )
    .unwrap();
    assert_eq!(got, (3, 3 + 2 + 1));
    // In memory, the same.
    let whole = in_memory(&mut Long::new(b"", 1 << 20, b"\nxy\nz\n", 4096));
    let mem = Raw::parse_file().parse_next(&mut ParseBytes {
        input: LocatingSlice::new(&whole[..]),
        state: ParseContext::<()>::default(),
    });
    assert_eq!(mem.ok(), Some(got));
}
