//! `recover(body, sync, |e, at| …)`: a `recover` that makes a value of what
//! failed (Nikaia #5074).
//!
//! The fast pass carries no error, and a parse that recovers succeeds, so no
//! second pass over the input comes to say what was wrong. An item that
//! failed is therefore diagnosed on its own, there and then: once the parse
//! is known to go on, the body runs once more from its start with
//! [`ParseError`], and that error goes to the closure. An item that matches
//! costs what it costs under a plain `recover`.

use super::depth::passed;
use super::reader::{count_lines, Lines};
use super::{cut_begin, CutBy, InputOf, RtError, Slice, TRIVIA_UNSEEN};
use crate::error::{Excerpt, ParseError};
use std::ops::Range;
use winnow::error::ErrMode;
use winnow::stream::{AsBStr, Location, Stream};
use winnow::Parser;

/// Which failures of its body a `recover(…)` recovers from
/// (`winnow_grammar_model::recover`).
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Recovers {
    /// There is no cut `=>` in the body: its backtracks.
    Backtracks,
    /// There is one, and no action may end the parse with a cut of its own:
    /// every cut failure too, but that of a byte that is not UTF-8.
    Cuts,
    /// An action may: only a cut that says it is a `=>`'s ([`super::cut`]).
    NotedCuts,
}

impl Recovers {
    #[inline(always)]
    fn from<E>(self, e: &ErrMode<E>, by: CutBy, text: bool) -> bool {
        match e {
            ErrMode::Backtrack(_) => true,
            ErrMode::Cut(_) => {
                self != Recovers::Backtracks
                    && match by {
                        CutBy::Arrow => true,
                        CutBy::Unnoted => self != Recovers::NotedCuts,
                        // Text cannot fail by a byte that is not UTF-8.
                        CutBy::Utf8 => text,
                    }
            }
            ErrMode::Incomplete(_) => false,
        }
    }
}

/// `recover(body, sync, make)` in the rule `rule`: `body`, or where it fails
/// the skip to `sync` and the value `make` gives for the error and the range
/// skipped - from where `body` began to where the parse goes on, at the whole
/// input's positions.
///
/// `again` is `body` over [`ParseError`]. The diagnosing pass, which has the
/// error already, does not run it.
#[doc(hidden)]
#[inline]
#[allow(clippy::too_many_arguments)]
pub fn recover_with<'a, B: Slice, Cx, O, Skipped, Synced, Bo, D, K, Y, M, E>(
    mut body: Bo,
    mut again: D,
    mut skip: K,
    mut sync: Y,
    mut make: M,
    recovers: Recovers,
    books: bool,
    rule: &'static str,
) -> impl FnMut(&mut InputOf<B, Cx>) -> Result<O, ErrMode<E>>
where
    Cx: crate::Ctx,
    Bo: Parser<InputOf<B, Cx>, O, ErrMode<E>>,
    D: FnMut(&mut InputOf<B, Cx>) -> Result<O, ErrMode<ParseError>>,
    K: Parser<InputOf<B, Cx>, Skipped, ErrMode<E>>,
    Y: Parser<InputOf<B, Cx>, Synced, ErrMode<E>>,
    M: FnMut(ParseError, Range<usize>, &InputOf<B, Cx>) -> O,
    E: RtError<'a, Cx, B>,
{
    move |input| {
        let start = input.checkpoint();
        let at = input.current_token_start();
        // Whether this pass keeps the cut stash (`rt::recorded_commit`).
        let depth = if books { cut_begin(input) } else { 0 };
        if recovers == Recovers::NotedCuts || !B::TEXT {
            input.state.cx_mut().cut_by = CutBy::Unnoted;
        }
        if E::RECORDING {
            return diagnosing(
                &mut body, &mut skip, &mut sync, &mut make, recovers, rule, input,
            );
        }
        let e = match body.parse_next(input) {
            Ok(v) => return Ok(v),
            Err(e) => e,
        };
        if passed::<_, _, E>(input) || !recovers.from(&e, input.state.cx().cut_by, B::TEXT) {
            return Err(e);
        }
        input.state.cx_mut().cut_by = CutBy::Unnoted;
        input.reset(&start);
        if books {
            input.state.cx_mut().cut_stash.truncate(depth);
        }
        // Nothing is diagnosed before the parse is known to go on.
        skip.parse_next(input)?;
        sync.parse_next(input)?;
        if place_wanted(input) {
            return Err(ErrMode::Cut(E::from_input(input)));
        }
        let end = input.checkpoint();
        input.reset(&start);
        let e = match diagnosed(&mut again, recovers, rule, input) {
            Ok(e) => e,
            // It matches the second time, or ends the parse: the body reads
            // a state its first run changed.
            Err(Ok(v)) => return Ok(v),
            Err(Err(e)) => return Err(e.map(E::from_parse_error)),
        };
        input.reset(&end);
        input.state.cx_mut().record_recovery(None);
        Ok(made(&mut make, e, at, input))
    }
}

/// [`recover_with`] in the diagnosing pass: the error the body fails with is
/// the one the closure gets.
fn diagnosing<'a, B: Slice, Cx, O, Skipped, Synced, Bo, K, Y, M, E>(
    body: &mut Bo,
    skip: &mut K,
    sync: &mut Y,
    make: &mut M,
    recovers: Recovers,
    rule: &'static str,
    input: &mut InputOf<B, Cx>,
) -> Result<O, ErrMode<E>>
where
    Cx: crate::Ctx,
    Bo: Parser<InputOf<B, Cx>, O, ErrMode<E>>,
    K: Parser<InputOf<B, Cx>, Skipped, ErrMode<E>>,
    Y: Parser<InputOf<B, Cx>, Synced, ErrMode<E>>,
    M: FnMut(ParseError, Range<usize>, &InputOf<B, Cx>) -> O,
    E: RtError<'a, Cx, B>,
{
    let start = input.checkpoint();
    let at = input.current_token_start();
    let outer = Outer::set_aside(input);
    let r = body.parse_next(input);
    let e = match r {
        Ok(v) => {
            outer.rejoin(input);
            return Ok(v);
        }
        Err(e)
            if !passed::<_, _, E>(input) && recovers.from(&e, input.state.cx().cut_by, B::TEXT) =>
        {
            e
        }
        Err(e) => {
            outer.rejoin_open(input);
            return Err(e);
        }
    };
    input.state.cx_mut().cut_by = CutBy::Unnoted;
    let cut = matches!(e, ErrMode::Cut(_));
    let (ErrMode::Backtrack(e) | ErrMode::Cut(e)) = e else {
        unreachable!("an incomplete input is not recovered from")
    };
    let e = e
        .into_parse_error()
        .unwrap_or_else(|| ParseError::from_stream(input));
    let best = best(input, cut, e.clone(), rule);
    // What `recover` fails with where `sync` never comes: what the body did,
    // as a plain `recover` has it.
    let failed = if cut { best.clone() } else { e };
    let failed = |_| ErrMode::Backtrack(E::from_parse_error(failed));
    outer.rejoin(input);
    input.reset(&start);
    match skip.parse_next(input).map(|_| ()) {
        Err(ErrMode::Backtrack(e)) => return Err(failed(e)),
        r => r?,
    }
    match sync.parse_next(input).map(|_| ()) {
        Err(ErrMode::Backtrack(e)) => return Err(failed(e)),
        r => r?,
    }
    input.state.cx_mut().record_recovery(Some(best.clone()));
    Ok(made(make, best, at, input))
}

/// Why the body failed, by running it once more with the diagnosing engine.
/// `Err`: it did not fail this time, or in a way that is not recovered from.
#[cold]
fn diagnosed<B: Slice, Cx: crate::Ctx, O, D>(
    again: &mut D,
    recovers: Recovers,
    rule: &'static str,
    input: &mut InputOf<B, Cx>,
) -> Result<ParseError, Result<O, ErrMode<ParseError>>>
where
    D: FnMut(&mut InputOf<B, Cx>) -> Result<O, ErrMode<ParseError>>,
{
    let cx = input.state.cx();
    // What the body recovered from within itself was counted by the first
    // run.
    let recovered = (cx.recoveries, cx.recovered.len());
    let outer = Outer::set_aside(input);
    let r = again(input);
    let r = match r {
        Err(e) if recovers.from(&e, input.state.cx().cut_by, B::TEXT) => {
            let cut = matches!(e, ErrMode::Cut(_));
            match e {
                ErrMode::Backtrack(e) | ErrMode::Cut(e) => Ok(best(input, cut, e, rule)),
                e => Err(Err(e)),
            }
        }
        r => Err(r),
    };
    outer.put_back(input);
    let cx = input.state.cx_mut();
    cx.cut_by = CutBy::Unnoted;
    cx.recoveries = recovered.0;
    cx.recovered.truncate(recovered.1);
    r
}

/// The body's failure as the parse would report it, had it ended there
/// (`rt::finish`): the best of what came out and what was recorded on the
/// way, in the rule the `recover` is written in.
fn best<B: Slice, Cx: crate::Ctx>(
    input: &InputOf<B, Cx>,
    cut: bool,
    e: ParseError,
    rule: &'static str,
) -> ParseError {
    let cx = input.state.cx();
    let mut e = if cut {
        cx.best_after_cut(e)
    } else {
        cx.best(e)
    };
    e.push_rule(rule);
    e
}

/// The closure's value for the failure `e`, both it and the range from `at`
/// to here moved to the whole input's positions.
fn made<B: Slice, Cx: crate::Ctx, O, M>(
    make: &mut M,
    mut e: ParseError,
    at: usize,
    input: &mut InputOf<B, Cx>,
) -> O
where
    M: FnMut(ParseError, Range<usize>, &InputOf<B, Cx>) -> O,
{
    locate(input, &mut e);
    let end = input.current_token_start();
    let cx = input.state.cx();
    make(e, cx.pos(at)..cx.pos(end), input)
}

/// Calls the closure a grammar wrote: its bound gives the parameters their
/// types.
#[doc(hidden)]
#[inline(always)]
pub fn made_by<O>(
    make: impl FnOnce(ParseError, Range<usize>) -> O,
    e: ParseError,
    at: Range<usize>,
) -> O {
    make(e, at)
}

/// What the parse around the body has recorded, set aside while the body
/// runs: the failure of the item is judged by what the item found, the same
/// in both passes, whatever the parse before it tried.
struct Outer {
    rules: Vec<&'static str>,
    furthest: Option<ParseError>,
    cut_stash: Vec<Option<ParseError>>,
    in_trivia: bool,
    in_lookahead: bool,
}

impl Outer {
    fn set_aside<B: Slice, Cx: crate::Ctx>(input: &mut InputOf<B, Cx>) -> Self {
        let cx = input.state.cx_mut();
        // A skip already made records nothing when it is asked for again.
        cx.trivia_memo = TRIVIA_UNSEEN;
        cx.last_trivia = (usize::MAX, usize::MAX);
        Outer {
            rules: std::mem::take(&mut cx.rules),
            furthest: cx.furthest.take(),
            cut_stash: std::mem::take(&mut cx.cut_stash),
            in_trivia: std::mem::take(&mut cx.in_trivia),
            in_lookahead: std::mem::take(&mut cx.in_lookahead),
        }
    }

    /// Back as it was, without what the body recorded.
    fn put_back<B: Slice, Cx: crate::Ctx>(self, input: &mut InputOf<B, Cx>) {
        let cx = input.state.cx_mut();
        cx.rules = self.rules;
        cx.furthest = self.furthest;
        cx.cut_stash = self.cut_stash;
        cx.in_trivia = self.in_trivia;
        cx.in_lookahead = self.in_lookahead;
    }

    /// A record of the body as it would have been made with the rules around
    /// it on the stack.
    fn seen_from_here(&self, e: Option<ParseError>) -> Option<ParseError> {
        // What a lookahead records is not kept at all.
        let mut e = e.filter(|_| !self.in_lookahead)?;
        e.trivia |= self.in_trivia;
        for r in self.rules.iter().rev() {
            e.push_rule(r);
        }
        Some(e)
    }

    /// The body is done with: what it recorded competes with the rest.
    fn rejoin<B: Slice, Cx: crate::Ctx>(self, input: &mut InputOf<B, Cx>) {
        let cx = input.state.cx_mut();
        let stash = std::mem::take(&mut cx.cut_stash);
        let last = cx.furthest.take();
        let mut all = None;
        for e in stash.into_iter().chain([last]) {
            all = join(all, self.seen_from_here(e));
        }
        self.put_back(input);
        let cx = input.state.cx_mut();
        cx.furthest = join(cx.furthest.take(), all);
    }

    /// The body ends the parse: the cuts it left open stay open, and what
    /// was recorded before them does not compete.
    fn rejoin_open<B: Slice, Cx: crate::Ctx>(self, input: &mut InputOf<B, Cx>) {
        let cx = input.state.cx_mut();
        let stash = std::mem::take(&mut cx.cut_stash);
        let last = cx.furthest.take();
        let mut mine: Vec<_> = stash
            .into_iter()
            .chain([last])
            .map(|e| self.seen_from_here(e))
            .collect();
        self.put_back(input);
        let cx = input.state.cx_mut();
        mine[0] = join(cx.furthest.take(), mine[0].take());
        cx.furthest = mine.pop().flatten();
        cx.cut_stash.append(&mut mine);
    }
}

/// Two records, the earlier first.
fn join(a: Option<ParseError>, b: Option<ParseError>) -> Option<ParseError> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.merge(b)),
        (a, b) => a.or(b),
    }
}

/// **Where the window of a stream's step lies among the lines of the
/// stream**: what an error made inside the step needs to show its line
/// ([`Excerpt`]), since the step sees nothing before its window. In memory
/// the default, the start of the input.
#[doc(hidden)]
#[derive(Debug, Clone, Default)]
pub struct Place {
    /// `\n` before the window.
    lines: usize,
    /// Where the line the window begins on began, in the stream.
    line_start: usize,
    /// What the stream still has of that line, before the window.
    prefix: Vec<u8>,
    /// What the hole in the window holds of lines
    /// ([`Holes::newlines`](super::reader::Holes::newlines)), if there is one.
    hole: Option<(usize, usize)>,
    /// The start of a line in the window (or 0, the window's) and the `\n`
    /// between the window's start and it: counted for the last error, so that
    /// many errors in one input count its lines once.
    seen: (usize, usize),
}

impl Place {
    /// The place `start` bytes into what `lines` has; `hole`, where a hole
    /// comes after it.
    pub(super) fn at(lines: Lines<'_>, start: usize, hole: Option<(usize, usize)>) -> Self {
        let before = &lines.bytes[..start];
        let (from, line_start) = match memchr::memrchr(b'\n', before) {
            Some(i) => (i + 1, lines.dropped + i + 1),
            None => (0, lines.line_start),
        };
        Place {
            lines: lines.lines + count_lines(before),
            line_start,
            prefix: before[from..].to_vec(),
            hole,
            seen: (0, 0),
        }
    }

    /// The line of the byte at `at` of `window`, which begins at `origin` in
    /// the stream; `hole` is the hole in the window
    /// ([`StepDrops::hole`](crate::StepDrops::hole)).
    fn excerpt(
        &mut self,
        window: &[u8],
        origin: usize,
        hole: (usize, usize),
        at: usize,
    ) -> Option<Excerpt> {
        let (h, d) = hole;
        if at >= h {
            // Past the hole: a line that began in it or before it is shown
            // from the hole on, as `Buf::excerpt` has it.
            let before = &window[..h];
            let (hole_lines, after) = self.hole.unwrap_or((0, usize::MAX));
            let line_start = match memchr::memrchr(b'\n', before) {
                _ if after != usize::MAX => after,
                Some(i) => origin + i + 1,
                None => self.line_start,
            };
            let dropped = origin + h + d;
            return Lines {
                bytes: &window[h..],
                dropped,
                lines: self.lines + count_lines(before) + hole_lines,
                line_start,
            }
            .excerpt(dropped + (at - h));
        }
        let (from, lines) = if at >= self.seen.0 { self.seen } else { (0, 0) };
        match memchr::memrchr(b'\n', &window[from..at]) {
            Some(i) => {
                let line = from + i + 1;
                self.seen = (line, lines + count_lines(&window[from..line]));
            }
            None => self.seen = (from, lines),
        }
        let (line, lines) = self.seen;
        let lines = self.lines + lines;
        if line == 0 && !self.prefix.is_empty() {
            let end = memchr::memchr(b'\n', &window[at..]).map_or(window.len(), |i| at + i);
            let bytes = [&self.prefix[..], &window[..end]].concat();
            return Lines {
                bytes: &bytes,
                dropped: origin - self.prefix.len(),
                lines,
                line_start: self.line_start,
            }
            .excerpt(origin + at);
        }
        Lines {
            bytes: &window[line..],
            dropped: origin + line,
            lines,
            line_start: if line == 0 {
                self.line_start
            } else {
                origin + line
            },
        }
        .excerpt(origin + at)
    }
}

/// Before a parse in memory of a grammar with such a `recover(…)`: what an
/// earlier parse on this context counted of the lines of its input means
/// nothing in this one.
#[doc(hidden)]
pub fn forget_place<B: Slice, Cx: crate::Ctx>(input: &mut InputOf<B, Cx>) {
    if let Some(d) = &mut input.state.cx_mut().drops {
        d.places = false;
        d.place = None;
        d.place_wanted = false;
    }
}

/// Whether the step has to be parsed again before an error can be made in it:
/// the stream has not said where its window lies ([`Place`]). It does where
/// this asks, so a stream whose items match never works it out.
fn place_wanted<B: Slice, Cx: crate::Ctx>(input: &mut InputOf<B, Cx>) -> bool {
    let cx = input.state.cx_mut();
    let Some(d) = &mut cx.drops else {
        return false;
    };
    if !d.places || d.place.is_some() {
        return false;
    }
    d.place_wanted = true;
    cx.touched = true;
    true
}

/// Moves `e`, an error in this window, to its place in the whole input, and
/// gives it the line it is on: a stream has dropped it when the error is read,
/// and in memory the closure need not have the source at hand.
fn locate<B: Slice, Cx: crate::Ctx>(input: &mut InputOf<B, Cx>, e: &mut ParseError) {
    if e.is_undiagnosed() {
        return;
    }
    let mut whole = input.input.clone();
    whole.reset_to_start();
    let bytes: &[u8] = whole.as_bstr();
    let at = e.offset.min(bytes.len());
    let cx = input.state.cx_mut();
    // The word found there, or its line, may go on past what a stream has
    // read; outside of one nobody asks.
    let rest = &bytes[at..];
    if rest.len() < 64 && !rest.contains(&b'\n') {
        cx.touched = true;
    }
    let counts = cx.positions.counts_lines();
    let origin = cx.origin;
    let d = cx.drops.get_or_insert_with(Box::default);
    let hole = d.hole;
    e.excerpt = d
        .place
        .get_or_insert_with(Place::default)
        .excerpt(bytes, origin, hole, at);
    if let (false, Some(x)) = (counts, &mut e.excerpt) {
        x.line = 0;
    }
    e.offset = cx.pos(e.offset);
    if let Some(b) = e.begun_at {
        e.begun_at = Some(cx.pos(b));
    }
}
