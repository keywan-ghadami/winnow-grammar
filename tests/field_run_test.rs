//! A run of fields - `F "\t" F "\t" F "\t"`, each `F` an `until` of single
//! bytes whose value nobody reads, each separator one of those bytes - is
//! one scan (Nikaia #4532). The claim is that nothing observable changes:
//! every rule below exists twice, once as written and once with an empty
//! literal after each separator, which matches everywhere and breaks the
//! run, so the second is parsed field by field. Both are run on every string
//! up to six characters over an alphabet that holds every byte a field stops
//! at, and on long random records, and must agree on the value, on how much
//! was consumed, and on the rendered error.
//!
//! A run may mix fields written differently - an inline `until`, rules -
//! as long as they stop at the same bytes and end in the same separator.
//!
//! The streams (ADR 27 §3) are run as well, fed a byte at a time and in two
//! pieces split at every byte: the run is one edge there, and what a reader
//! gives back must be what the parse in memory gives.

use std::io::Read;
use winnow::stream::{LocatingSlice, Stream};
use winnow::Parser;
use winnow_grammar::rt::Reading;
use winnow_grammar::{grammar, ParseBytes, ParseContext, ParseError, ParseInput};

/// The same rules over text and over bytes.
macro_rules! fields_grammar {
    ($name:ident $($input:tt)*) => {
        grammar! {
            grammar $name {
                $($input)*

                // Through a rule whose one alternative is the `until`.
                pub CALL -> usize = F "\t" F "\t" F "\t" r:until("\n" | eof) -> { r.len() }
                pub CALL_REF -> usize = F "\t" "" F "\t" "" F "\t" "" r:until("\n" | eof) -> { r.len() }

                // A run that fails is backtracked over.
                pub ALT -> i64 =
                    F "\t" F "\t" F "\t" r:until("\n" | eof) -> { r.len() as i64 }
                  | r:until("\n" | eof) -> { -(r.len() as i64) }
                pub ALT_REF -> i64 =
                    F "\t" "" F "\t" "" F "\t" "" r:until("\n" | eof) -> { r.len() as i64 }
                  | r:until("\n" | eof) -> { -(r.len() as i64) }

                // Written out, and without `eof`: a field that runs to the
                // end leaves its separator to fail there.
                pub INLINE -> usize =
                    until("\t" | "\n") "\t" until("\t" | "\n") "\t" r:until("\n" | eof) -> { r.len() }
                pub INLINE_REF -> usize =
                    until("\t" | "\n") "\t" "" until("\t" | "\n") "\t" "" r:until("\n" | eof) -> { r.len() }

                // Three bytes, two fields ended by one and a third by another.
                pub THREE -> usize =
                    G ";" G ";" G "\t" r:until("\n" | eof) -> { r.len() }
                pub THREE_REF -> usize =
                    G ";" "" G ";" "" G "\t" "" r:until("\n" | eof) -> { r.len() }

                // `line_ending` among the bytes: a field stops before `\r\n`
                // and before `\n`, never at a `\r` alone.
                pub LE -> usize =
                    E "\t" E "\t" E "\t" r:until(line_ending | eof) -> { r.len() }
                pub LE_REF -> usize =
                    E "\t" "" E "\t" "" E "\t" "" r:until(line_ending | eof) -> { r.len() }

                // Behind a commit point: a failure in the run is a cut.
                pub CUT -> usize =
                    "@" => F "\t" F "\t" r:until("\n" | eof) -> { r.len() }
                  | r:until("\n" | eof) -> { r.len() + 100 }
                pub CUT_REF -> usize =
                    "@" => F "\t" "" F "\t" "" r:until("\n" | eof) -> { r.len() }
                  | r:until("\n" | eof) -> { r.len() + 100 }

                // Between runs matched by index (ADR 24 §8), whose
                // separator next to the run is the run's.
                pub FIXED -> usize =
                    "@" "@" F "\t" F "\t" ";" ";" r:until("\n" | eof) -> { r.len() }
                pub FIXED_REF -> usize =
                    "@" "@" F "\t" "" F "\t" "" ";" ";" r:until("\n" | eof) -> { r.len() }

                // In a group nobody reads: the sequence parser.
                pub OPT -> usize =
                    ("@" F "\t" F "\t" F "\t")? r:until("\n" | eof) -> { r.len() }
                pub OPT_REF -> usize =
                    ("@" F "\t" "" F "\t" "" F "\t" "")? r:until("\n" | eof) -> { r.len() }
                pub REP -> usize =
                    (G ";" G ";")* r:until("\n" | eof) -> { r.len() }
                pub REP_REF -> usize =
                    (G ";" "" G ";" "")* r:until("\n" | eof) -> { r.len() }

                // Fields written differently that stop at the same bytes:
                // one run, the fields it did not find parsed one by one.
                pub MIXED -> usize =
                    F "\t" until("\n" | "\t") "\t" H "\t" E "\t" r:until("\n" | eof) -> { r.len() }
                pub MIXED_REF -> usize =
                    F "\t" "" until("\n" | "\t") "\t" "" H "\t" "" E "\t" "" r:until("\n" | eof) -> { r.len() }

                // Records of fields, read from a stream: one with another
                // alternative to fall back to, one without.
                #[stream]
                pub RECS -> Vec<i64> =
                    v:fold(REC, Vec::new, |mut v: Vec<i64>, r: i64| { v.push(r); v }) -> { v }
                REC -> i64 =
                    not(eof) F "\t" F "\t" F "\t" r:until("\n" | eof) NL -> { r.len() as i64 }
                  | not(eof) r:until("\n" | eof) NL -> { -(r.len() as i64) }
                #[stream]
                pub RECS_REF -> Vec<i64> =
                    v:fold(REC_REF, Vec::new, |mut v: Vec<i64>, r: i64| { v.push(r); v }) -> { v }
                REC_REF -> i64 =
                    not(eof) F "\t" "" F "\t" "" F "\t" "" r:until("\n" | eof) NL -> { r.len() as i64 }
                  | not(eof) r:until("\n" | eof) NL -> { -(r.len() as i64) }

                #[stream]
                pub STRICT -> Vec<usize> =
                    v:fold(SREC, Vec::new, |mut v: Vec<usize>, r: usize| { v.push(r); v }) -> { v }
                SREC -> usize = not(eof) F "\t" F "\t" F "\t" r:until("\n" | eof) NL -> { r.len() }
                #[stream]
                pub STRICT_REF -> Vec<usize> =
                    v:fold(SREC_REF, Vec::new, |mut v: Vec<usize>, r: usize| { v.push(r); v }) -> { v }
                SREC_REF -> usize = not(eof) F "\t" "" F "\t" "" F "\t" "" r:until("\n" | eof) NL -> { r.len() }

                #[stream]
                pub LERECS -> Vec<usize> =
                    v:fold(LEREC, Vec::new, |mut v: Vec<usize>, r: usize| { v.push(r); v }) -> { v }
                LEREC -> usize = not(eof) E "\t" E "\t" r:until(line_ending | eof) (line_ending | eof) -> { r.len() }
                #[stream]
                pub LERECS_REF -> Vec<usize> =
                    v:fold(LEREC_REF, Vec::new, |mut v: Vec<usize>, r: usize| { v.push(r); v }) -> { v }
                LEREC_REF -> usize = not(eof) E "\t" "" E "\t" "" r:until(line_ending | eof) (line_ending | eof) -> { r.len() }

                #[stream]
                pub MIXRECS -> Vec<usize> =
                    v:fold(MIXREC, Vec::new, |mut v: Vec<usize>, r: usize| { v.push(r); v }) -> { v }
                MIXREC -> usize = not(eof) F "\t" H "\t" E "\t" r:until("\n" | eof) NL -> { r.len() }
                #[stream]
                pub MIXRECS_REF -> Vec<usize> =
                    v:fold(MIXREC_REF, Vec::new, |mut v: Vec<usize>, r: usize| { v.push(r); v }) -> { v }
                MIXREC_REF -> usize = not(eof) F "\t" "" H "\t" "" E "\t" "" r:until("\n" | eof) NL -> { r.len() }

                rule F = until("\t" | "\n" | eof) -> { }
                rule H = until("\n" | "\t") -> { }
                rule G = until(";" | "\t" | "\n") -> { }
                rule E = until("\t" | line_ending | eof) -> { }
                rule NL = ("\n" | eof) -> { }
            }
        }
    };
}

fields_grammar!(Text);
fields_grammar!(Bytes input bytes;);

fn run_text<'a, O, P>(mut p: P, input: &'a str) -> (Result<O, String>, usize)
where
    P: Parser<ParseInput<'a, ()>, O, ParseError>,
{
    let mut stream = ParseInput {
        input: LocatingSlice::new(input),
        state: ParseContext::<()>::default(),
    };
    // The rule's own name is the one thing the two spellings may not share.
    let result = p
        .parse_next(&mut stream)
        .map_err(|e| e.render(input).replace("_REF", ""));
    (result, input.len() - stream.eof_offset())
}

fn run_bytes<'a, O, P>(mut p: P, input: &'a [u8]) -> (Result<O, String>, usize)
where
    P: Parser<ParseBytes<'a, ()>, O, ParseError>,
{
    let mut stream = ParseBytes {
        input: LocatingSlice::new(input),
        state: ParseContext::<()>::default(),
    };
    let result = p
        .parse_next(&mut stream)
        .map_err(|e| e.render(input).replace("_REF", ""));
    (result, input.len() - stream.eof_offset())
}

/// Every string of up to `len` characters over `alphabet`.
fn strings(alphabet: &[char], len: usize) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut layer = vec![String::new()];
    for _ in 0..len {
        let mut next = Vec::with_capacity(layer.len() * alphabet.len());
        for s in &layer {
            for c in alphabet {
                let mut t = s.clone();
                t.push(*c);
                next.push(t);
            }
        }
        out.extend(next.iter().cloned());
        layer = next;
    }
    out
}

/// A tiny deterministic generator.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as usize
    }
}

/// Records of fields of up to 40 bytes, so that a field may end inside the
/// 16 bytes the scan looks at first, past them, or after a whole vector.
fn records(seed: u64, count: usize) -> Vec<String> {
    let mut rng = Rng(seed);
    let ends = ['\t', '\t', '\t', '\t', '\n', ';', '\r', '@'];
    (0..count)
        .map(|_| {
            let fields = rng.next() % 6;
            let mut s = String::new();
            for _ in 0..fields {
                let len = [0, 1, 3, 14, 15, 16, 17, 31, 40][rng.next() % 9];
                s.extend((0..len).map(|_| (b'a' + (rng.next() % 26) as u8) as char));
                s.push(ends[rng.next() % ends.len()]);
            }
            if rng.next().is_multiple_of(2) {
                s.pop();
            }
            s
        })
        .collect()
}

const ALPHABET: [char; 6] = ['a', '\t', '\n', ';', '\r', '@'];

fn inputs() -> Vec<String> {
    let mut all = strings(&ALPHABET, 6);
    all.extend(records(7, 3000));
    all
}

macro_rules! agree {
    ($fast:ident, $reference:ident) => {
        let all = inputs();
        for s in &all {
            let fast = run_text(Text::$fast(), s);
            let reference = run_text(Text::$reference(), s);
            assert_eq!(
                fast,
                reference,
                "text: {} and {} disagree on {s:?}",
                stringify!($fast),
                stringify!($reference)
            );
            let fast = run_bytes(Bytes::$fast(), s.as_bytes());
            let reference = run_bytes(Bytes::$reference(), s.as_bytes());
            assert_eq!(
                fast,
                reference,
                "bytes: {} and {} disagree on {s:?}",
                stringify!($fast),
                stringify!($reference)
            );
        }
    };
}

#[test]
fn a_run_through_a_rule_agrees() {
    agree!(parse_CALL, parse_CALL_REF);
}

#[test]
fn a_run_that_is_backtracked_over_agrees() {
    agree!(parse_ALT, parse_ALT_REF);
}

#[test]
fn a_run_written_out_agrees() {
    agree!(parse_INLINE, parse_INLINE_REF);
}

#[test]
fn a_run_over_three_bytes_agrees() {
    agree!(parse_THREE, parse_THREE_REF);
}

#[test]
fn a_run_that_stops_at_line_endings_agrees() {
    agree!(parse_LE, parse_LE_REF);
}

#[test]
fn a_run_after_a_commit_point_agrees() {
    agree!(parse_CUT, parse_CUT_REF);
}

#[test]
fn a_run_between_runs_matched_by_index_agrees() {
    agree!(parse_FIXED, parse_FIXED_REF);
}

#[test]
fn a_run_in_a_group_nobody_reads_agrees() {
    agree!(parse_OPT, parse_OPT_REF);
    agree!(parse_REP, parse_REP_REF);
}

#[test]
fn a_run_of_fields_written_differently_agrees() {
    agree!(parse_MIXED, parse_MIXED_REF);
}

#[test]
fn a_run_yields_and_fails_where_the_fields_do() {
    let p = Text::parse_CALL;
    assert_eq!(run_text(p(), "a\tbb\t\tccc"), (Ok(3), 9));
    // Fewer tabs, an early line end, the end in each field.
    for s in ["a\tb", "a\tb\n\t", "a\t\nb\tc\t", "", "a", "a\t", "a\tb\t"] {
        let fast = run_text(p(), s);
        assert!(fast.0.is_err(), "{s:?}: {fast:?}");
        assert_eq!(fast, run_text(Text::parse_CALL_REF(), s), "{s:?}");
    }
}

/// Hands out at most `step` bytes per read, and after the first `split`
/// bytes everything that is left.
struct Pieces<'d> {
    data: &'d [u8],
    split: usize,
    step: usize,
}

impl Read for Pieces<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let want = if self.split > 0 {
            self.split.min(self.step)
        } else {
            usize::MAX
        };
        let n = want.min(buf.len()).min(self.data.len());
        buf[..n].copy_from_slice(&self.data[..n]);
        self.data = &self.data[n..];
        self.split = self.split.saturating_sub(n);
        Ok(n)
    }
}

/// The value, or the offset and message of the error.
fn outcome<T>(r: Result<T, ParseError>) -> Result<T, (usize, String)> {
    r.map_err(|e| (e.offset, e.headline().replace("_REF", "")))
}

/// Every way of reading `s`: a byte at a time, and in two pieces split at
/// each byte.
fn feeds(s: &[u8]) -> impl Iterator<Item = Pieces<'_>> {
    let by_byte = Pieces {
        data: s,
        split: s.len(),
        step: 1,
    };
    std::iter::once(by_byte).chain((0..=s.len()).map(move |split| Pieces {
        data: s,
        split,
        step: usize::MAX,
    }))
}

macro_rules! agree_stream {
    ($g:ident, $rule:ident, $reference:ident, $reader:ident, $run:ident, $as:ident, $stream_of:ident) => {
        let mut all = strings(&ALPHABET, 5);
        all.extend(records(11, 300).chunks(3).map(|r| r.join("\n")));
        for s in &all {
            let input = s.$as();
            let mem = $run($g::$rule(), input);
            assert_eq!(
                mem,
                $run($g::$reference(), input),
                "{}::{} in memory on {s:?}",
                stringify!($g),
                stringify!($rule)
            );
            let mem = outcome($g::$rule().parse_next(&mut $stream_of(input)));
            for feed in feeds(s.as_bytes()) {
                let (split, step) = (feed.split, feed.step);
                let mut ctx = ParseContext::<()>::default();
                let got = outcome($g::$reader(feed, &mut ctx, Reading::new(1, 1 << 20)));
                assert_eq!(
                    got,
                    mem,
                    "{}::{} read split at {split} step {step} on {s:?}",
                    stringify!($g),
                    stringify!($rule)
                );
            }
        }
    };
}

fn stream_of_text(s: &str) -> ParseInput<'_, ()> {
    ParseInput {
        input: LocatingSlice::new(s),
        state: ParseContext::<()>::default(),
    }
}

fn stream_of_bytes(s: &[u8]) -> ParseBytes<'_, ()> {
    ParseBytes {
        input: LocatingSlice::new(s),
        state: ParseContext::<()>::default(),
    }
}

#[test]
fn records_read_from_a_stream_agree() {
    agree_stream!(
        Text,
        parse_RECS,
        parse_RECS_REF,
        parse_RECS_reader,
        run_text,
        as_str,
        stream_of_text
    );
    agree_stream!(
        Text,
        parse_STRICT,
        parse_STRICT_REF,
        parse_STRICT_reader,
        run_text,
        as_str,
        stream_of_text
    );
    agree_stream!(
        Text,
        parse_LERECS,
        parse_LERECS_REF,
        parse_LERECS_reader,
        run_text,
        as_str,
        stream_of_text
    );
    agree_stream!(
        Text,
        parse_MIXRECS,
        parse_MIXRECS_REF,
        parse_MIXRECS_reader,
        run_text,
        as_str,
        stream_of_text
    );
    agree_stream!(
        Bytes,
        parse_MIXRECS,
        parse_MIXRECS_REF,
        parse_MIXRECS_reader,
        run_bytes,
        as_bytes,
        stream_of_bytes
    );
    agree_stream!(
        Bytes,
        parse_RECS,
        parse_RECS_REF,
        parse_RECS_reader,
        run_bytes,
        as_bytes,
        stream_of_bytes
    );
    agree_stream!(
        Bytes,
        parse_STRICT,
        parse_STRICT_REF,
        parse_STRICT_reader,
        run_bytes,
        as_bytes,
        stream_of_bytes
    );
    agree_stream!(
        Bytes,
        parse_LERECS,
        parse_LERECS_REF,
        parse_LERECS_reader,
        run_bytes,
        as_bytes,
        stream_of_bytes
    );
}
