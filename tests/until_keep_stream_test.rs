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

// The `until` in a rule of its own: the cut that keeps the parse from going
// back into the dropped bytes is at the call (ADR 31), and the alternatives
// of `LINE` are tried before anything is dropped.
grammar! {
    grammar Called {
        #[stream]
        pub file -> Vec<String> =
            v:fold(LINE, Vec::new, |mut v: Vec<String>, l: String| { v.push(l); v }) -> { v }

        LINE -> String =
            h:HEAD => "\n" -> { format!("head {h}") }
          | w:text(until("\n")) @ s "\n" -> { format!("word {w} {s:?}") }

        HEAD -> &'a str = "#" h:text(until("\n"; keep: 4)) -> { h }
    }
}

// A line too long for `max:` falls to the next alternative without making
// the stream read it whole, and the `keep:` there drops it.
grammar! {
    grammar Either {
        #[stream]
        pub file -> Vec<String> =
            v:fold(LINE, Vec::new, |mut v: Vec<String>, l: String| { v.push(l); v }) -> { v }

        LINE -> String =
            w:text(until("\n"; max: 16)) "\n" -> { format!("short {w}") }
          | not(eof) h:text(until("\n"; keep: 8)) => "\n" -> { format!("long {h}") }
    }
}

// A field that ends at `;` may hold lines: the lines after it are counted
// on, with the ones it dropped. The `eof` after the fold fails back to
// before an item only to end the parse, so the `keep:` compiles.
grammar! {
    grammar Semi {
        #[stream]
        pub file -> usize =
            v:fold(ITEM, || 0usize, |n: usize, _h: ()| n + 1) eof -> { v }

        ITEM -> () = "#" => until(";"; keep: 2) ";" -> { () } | "ok" ";" -> { () }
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

#[test]
fn a_keep_in_a_called_rule_cut_at_the_call_drops_too() {
    let tail = b"\nab\n#cd\n";
    for len in [0, 3, 100, FRAME * 3 + 5, 1 << 20] {
        let mut ctx = ParseContext::<()>::default();
        let got = Called::parse_file_reader(Long::new(b"#", len, tail, 4096), &mut ctx, reading())
            .unwrap_or_else(|e| panic!("len {len}: {e:?}"));
        let head: String = (0..len.min(4))
            .map(|i| (b'a' + (i % 26) as u8) as char)
            .collect();
        let at = 1 + len + 1;
        assert_eq!(
            got,
            vec![
                format!("head {head}"),
                format!("word ab {:?}", at..at + 2),
                "head cd".to_string(),
            ],
            "len {len}"
        );
        if len < 1 << 16 {
            let whole = in_memory(&mut Long::new(b"#", len, tail, 4096));
            let mem = Called::parse_file().parse_next(&mut ParseInput {
                input: LocatingSlice::new(std::str::from_utf8(&whole).unwrap()),
                state: ParseContext::<()>::default(),
            });
            assert_eq!(mem.ok(), Some(got), "len {len}");
        }
    }
}

#[test]
fn a_line_over_max_falls_to_a_keep_that_drops_it() {
    for len in [1, 16, 17, FRAME * 2, 1 << 20] {
        let mut ctx = ParseContext::<()>::default();
        let got =
            Either::parse_file_reader(Long::new(b"", len, b"\nab\n", 4096), &mut ctx, reading())
                .unwrap_or_else(|e| panic!("len {len}: {e:?}"));
        let line: String = (0..len).map(|i| (b'a' + (i % 26) as u8) as char).collect();
        let first = if len <= 16 {
            format!("short {line}")
        } else {
            format!("long {}", &line[..8])
        };
        assert_eq!(got, vec![first, "short ab".to_string()], "len {len}");
        if len < 1 << 16 {
            let whole = in_memory(&mut Long::new(b"", len, b"\nab\n", 4096));
            let mem = Either::parse_file().parse_next(&mut ParseInput {
                input: LocatingSlice::new(std::str::from_utf8(&whole).unwrap()),
                state: ParseContext::<()>::default(),
            });
            assert_eq!(mem.ok(), Some(got), "len {len}");
        }
    }
}

#[test]
fn the_lines_a_drop_held_are_counted() {
    let mut field = Vec::new();
    for _ in 0..3000 {
        field.extend(b"abcdefghi\n");
    }
    // The error on a line after the field, and on the field's last line.
    for (between, tail) in [(&b"\n"[..], &b"ok;\n bad;"[..]), (b"", b"tail;ok; bad")] {
        let mut line = b"#".to_vec();
        line.extend(&field);
        line.extend(between);
        line.extend(tail);
        let whole = line.clone();
        let mem = Semi::parse_file().parse_next(&mut ParseInput {
            input: LocatingSlice::new(std::str::from_utf8(&whole).unwrap()),
            state: ParseContext::<()>::default(),
        });
        let mem = mem.unwrap_err();
        let want = mem.line_column(&whole);
        for step in [7, 256, 4096] {
            let mut ctx = ParseContext::<()>::default();
            let e = Semi::parse_file_reader(Long::new(&line, 0, b"", step), &mut ctx, reading())
                .unwrap_err();
            assert_eq!(e.offset, mem.offset, "step {step}");
            let x = e.excerpt.as_ref().expect("the stream kept the line");
            assert_eq!((x.line, x.column), want, "step {step}: {x:?}");
        }
    }
}
