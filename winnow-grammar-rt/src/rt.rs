//! Runtime helpers for the generated code - the places where the
//! diagnostics engine ([`crate::ParseError`]) steps in.
//!
//! Everything here works on a grammar's input with its context
//! ([`Input`](crate::rt::Input)) because it needs the state (`input.state`): that is where the
//! furthest failure position lives, which a successful backtrack would
//! otherwise discard. The error type is generic
//! ([`RtError`](crate::rt::RtError)): the same helper serves the fast pass
//! with `EmptyError` and the diagnosing pass with [`ParseError`] - see ADR 17.
//!
//! A helper that only steps, records and decides is generic over the slice
//! ([`Slice`](crate::rt::Slice): `&str` or `&[u8]`), so text and byte grammars share it. One
//! that hands back text is written here for [`ParseInput`] and again, over
//! [`ParseBytes`], in [`bytes`](crate::rt::bytes) - ADR 25.

use crate::ascii::AsciiClass;
use crate::error::{Diagnostics, ParseError};
use crate::Collect;
use crate::{Diagnose, FoldProgress, ParseInputOf};
use winnow::error::{AddContext, EmptyError, ErrMode, ParserError, StrContext};
use winnow::stream::{AsBStr, FindSlice, Location, Offset, Stream, StreamIsPartial};
use winnow::Parser;

pub mod bytes;
#[doc(hidden)]
pub mod depth;
mod find;
mod pool;
pub(crate) mod reader;
mod recover_with;
pub mod stream;
mod sync;

pub use find::{FindBytes, FindBytes2, FindBytes3};
pub use pool::{HeldItem, Hold, Kept, Sent};
#[doc(hidden)]
pub use pool::{Pool, Texts};
pub use reader::{fold_reader, fold_reader_as, text_block, Reading};
#[doc(hidden)]
pub use reader::{Buf, Buffer, Drops, Holes, NoDrops, Shelved};
#[doc(hidden)]
pub use recover_with::{forget_place, made_by, recover_with, Place, Recovers};
pub use stream::{
    edge, edge_exact, edge_quoted, edge_reach, edge_reach_exact, span_at, span_past, touch,
    AsyncRefill,
};

/// What a grammar reads: `&'a str` ([`ParseInput`](crate::ParseInput)) or, with `input bytes;`,
/// `&'a [u8]` ([`ParseBytes`](crate::ParseBytes)) - ADR 25. Sealed: the two
/// are all there is.
pub trait Slice:
    Stream + StreamIsPartial + Offset + Clone + AsBStr + std::fmt::Debug + sealed::Sealed
{
    /// The bytes `range` covers, as this slice type. Only called with a range
    /// [`frames_bytes`] produced, which for text lies on character
    /// boundaries.
    #[doc(hidden)]
    fn piece(&self, range: std::ops::Range<usize>) -> Self;
    /// Whether it is text, proved to be UTF-8.
    #[doc(hidden)]
    const TEXT: bool;
    /// Its length in bytes.
    #[doc(hidden)]
    fn len_bytes(&self) -> usize;
    /// Its first `n` bytes at most; for text, cut back to the character
    /// boundary at or before `n` (`until(t; keep: n)`, ADR 31).
    #[doc(hidden)]
    fn head(self, n: usize) -> Self;
}

impl Slice for &str {
    const TEXT: bool = true;
    #[inline]
    fn piece(&self, range: std::ops::Range<usize>) -> Self {
        &self[range]
    }
    #[inline(always)]
    fn len_bytes(&self) -> usize {
        self.len()
    }
    #[inline]
    fn head(self, n: usize) -> Self {
        if n >= self.len() {
            return self;
        }
        let mut end = n;
        while !self.is_char_boundary(end) {
            end -= 1;
        }
        &self[..end]
    }
}

impl Slice for &[u8] {
    const TEXT: bool = false;
    #[inline]
    fn piece(&self, range: std::ops::Range<usize>) -> Self {
        &self[range]
    }
    #[inline(always)]
    fn len_bytes(&self) -> usize {
        self.len()
    }
    #[inline]
    fn head(self, n: usize) -> Self {
        &self[..n.min(self.len())]
    }
}

mod sealed {
    pub trait Sealed {}
    impl Sealed for &str {}
    impl Sealed for &[u8] {}
}

/// A grammar's input over the slice `B`, with its context: [`ParseInput`](crate::ParseInput) for
/// `B = &str`, [`ParseBytes`](crate::ParseBytes) for `B = &[u8]`.
pub type Input<B, S = ()> = InputOf<B, crate::ParseContext<S>>;

/// [`Input`] over any [`Ctx`](crate::Ctx): what the generated rules read.
pub type InputOf<B, C> = winnow::stream::Stateful<winnow::stream::LocatingSlice<B>, C>;

/// The bounds the generated code puts on its error type parameter `E`:
/// winnow's own (`ParserError`; `AddContext` for `.context(..)`) and
/// [`Diagnostics`] for the helpers here. A blanket impl: [`ParseError`] and
/// winnow's `EmptyError` satisfy it, nothing implements it by hand. `B` is
/// the slice the grammar reads, text unless it says `input bytes;`.
pub trait RtError<'a, Cx, B = &'a str>:
    ParserError<InputOf<B, Cx>> + AddContext<InputOf<B, Cx>, StrContext> + Diagnostics
where
    Cx: crate::Ctx,
    B: Slice,
{
}

impl<'a, Cx, B, E> RtError<'a, Cx, B> for E
where
    Cx: crate::Ctx,
    B: Slice,
    E: ParserError<InputOf<B, Cx>> + AddContext<InputOf<B, Cx>, StrContext> + Diagnostics,
{
}

/// The input not yet consumed, as text. With [`advance`], what a run of
/// fixed-shape elements is matched with: by index into this slice, then one
/// step forward (ADR 24 §8).
///
/// The slice is taken without a character-boundary check: it ends at the end
/// of the input, which always is one.
#[inline]
pub fn rest<'a, Cx: crate::Ctx>(input: &ParseInputOf<'a, Cx>) -> &'a str {
    let n = input.eof_offset();
    // SAFETY: `n` is the length of the text not yet consumed; its end is the
    // end of a `&str`, a character boundary.
    unsafe { input.peek_slice_unchecked(n) }
}

/// Cut the first `n` bytes off the input without checking that `n` is a
/// character boundary - the one place this module does (ADR 24 §12a). Every
/// caller states why its `n` is one; they come down to three facts of UTF-8:
/// the position just before an ASCII byte, the one just after it, and the
/// end of the text are always character boundaries, because an ASCII byte is
/// a whole character and a continuation byte never follows one.
///
/// # Safety
///
/// `n` is at most the length of [`rest`] and a character boundary of it.
#[inline(always)]
unsafe fn take_on_boundary<'a, Cx: crate::Ctx>(
    input: &mut ParseInputOf<'a, Cx>,
    n: usize,
) -> &'a str {
    debug_assert!(rest(input).is_char_boundary(n));
    // SAFETY: the caller's guarantee, see above.
    unsafe { input.next_slice_unchecked(n) }
}

/// The one-byte text at `at` of `s`, for an indexed match that just compared
/// that byte with an ASCII literal (ADR 24 §8). The slice is cut unchecked
/// when the byte is ASCII, which the compare before it has shown; any other
/// `at` gets the checked slice, and its panic.
#[doc(hidden)]
#[inline(always)]
pub fn ascii_at(s: &str, at: usize) -> &str {
    if s.as_bytes().get(at).is_some_and(u8::is_ascii) {
        // SAFETY: byte `at` exists and is ASCII, so `at` is just before an
        // ASCII byte and `at + 1` just after it: both character boundaries.
        unsafe { s.get_unchecked(at..at + 1) }
    } else {
        &s[at..at + 1]
    }
}

/// Consume `n` bytes that [`rest`] showed to be matched.
///
/// The indexed match (ADR 24 §8) ends every run just after an ASCII byte it
/// compared - a digit, or the last byte of an ASCII literal - so the cut is
/// made unchecked when the byte before it is ASCII, which LLVM sees from the
/// compare it just made. Anything else (a run ending in a literal that is not
/// ASCII, or a caller with an arbitrary `n`) takes winnow's checked cut.
///
/// Always inlined: which codegen unit rustc puts it in decided whether LLVM
/// inlined it into a run's hot loop, and with it the compare it needs to see
/// (Nikaia's 1BRC: 244.0 -> 235.0 instructions a row at one unit).
#[inline(always)]
pub fn advance<Cx: crate::Ctx>(input: &mut ParseInputOf<'_, Cx>, n: usize) {
    if n > 0 && rest(input).as_bytes().get(n - 1).is_some_and(u8::is_ascii) {
        // SAFETY: byte `n - 1` exists and is ASCII, so `n` is just after an
        // ASCII byte: a character boundary.
        unsafe { take_on_boundary(input, n) };
    } else {
        input.next_slice(n);
    }
}
/// A literal of one ASCII byte - `";"`, `"\n"`, a `frame_end` whose boundary is
/// one - in the fast pass: one byte compared, one consumed (ADR 24 §8a).
///
/// winnow's `literal` compares a `&str` pair by pair in a loop and then cuts at
/// the end with a character-boundary check; for one byte that is most of the
/// cost of matching a separator. Consumed with an unchecked cut, as [`digit`]
/// is: the byte compared is ASCII, so one byte on is a character boundary; the
/// value is the same one-byte slice.
///
/// The diagnosing pass runs `literal` with its expectation as before, so the
/// error, and every message built from it, is unchanged.
#[inline]
pub fn lit_byte<'a, Cx: crate::Ctx, E: RtError<'a, Cx>>(
    byte: u8,
    lit: &'static str,
    char_lit: Option<char>,
) -> impl FnMut(&mut ParseInputOf<'a, Cx>) -> Result<&'a str, ErrMode<E>> {
    move |input| {
        if !E::RECORDING {
            return if byte.is_ascii() && rest(input).as_bytes().first() == Some(&byte) {
                // SAFETY: the first byte is `byte`, which is ASCII: offset 1 is
                // just after an ASCII byte, a character boundary.
                Ok(unsafe { take_on_boundary(input, 1) })
            } else {
                Err(ErrMode::Backtrack(E::from_input(input)))
            };
        }
        match char_lit {
            Some(c) => winnow::token::literal(c)
                .context(StrContext::Expected(
                    winnow::error::StrContextValue::CharLiteral(c),
                ))
                .parse_next(input),
            None => winnow::token::literal(lit)
                .context(StrContext::Expected(
                    winnow::error::StrContextValue::StringLiteral(lit),
                ))
                .parse_next(input),
        }
    }
}

/// `until("lit")` - consume everything before the next occurrence of a literal
/// terminator, without consuming the terminator itself.
///
/// The scan is the point: `find_slice` searches the raw input a machine word at
/// a time (memchr, with SIMD where the target has it and the same trick in
/// portable code where it does not), instead of running the terminator's parser
/// once per character. Byte-by-byte, a rule like `until(";")` over a large
/// input costs a parser call per byte, and a `recover` that has to skip a long
/// stretch is quadratic.
///
/// Never fails: with no terminator in the rest of the input it consumes to the
/// end, which is what a repetition-based `until` did.
pub fn scan_to_literal<'a, Cx: crate::Ctx, E>(
    needle: &'static str,
) -> impl FnMut(&mut ParseInputOf<'a, Cx>) -> Result<&'a str, ErrMode<E>> {
    move |input| {
        let end = match input.find_slice(needle) {
            Some(range) => range.start,
            None => input.eof_offset(),
        };
        // SAFETY: the start of a needle's match (a `&str`), the `\r` before
        // the `\n` found, or the end of the input.
        Ok(unsafe { take_to_hit(input, end) })
    }
}

/// `until(line_ending)` - consume the rest of the line, without consuming the
/// line ending.
///
/// Same scan as [`scan_to_literal`], plus the one thing a literal cannot
/// express: the terminator is two characters or one. Finding `\n` and then
/// looking at the byte before it is O(1) and settles `\r\n` correctly - a
/// scan for `"\r\n"` would run past an earlier bare `\n`, and a scan for
/// `"\n"` alone would leave the carriage return on the wrong side. A bare
/// `\r` is ordinary text, as it was before.
pub fn scan_to_line_ending<'a, Cx: crate::Ctx, E>(
) -> impl FnMut(&mut ParseInputOf<'a, Cx>) -> Result<&'a str, ErrMode<E>> {
    move |input| {
        let end = match input.find_slice('\n') {
            Some(range) => {
                let n = range.start;
                // The text before the newline; if it ends in `\r`, that
                // carriage return belongs to the line ending, not the line.
                if input.peek_slice(n).ends_with('\r') {
                    n - 1
                } else {
                    n
                }
            }
            None => input.eof_offset(),
        };
        // SAFETY: the start of a needle's match (a `&str`), the `\r` before
        // the `\n` found, or the end of the input.
        Ok(unsafe { take_to_hit(input, end) })
    }
}

/// The text up to a scan's hit, consumed, without a boundary check.
///
/// # Safety
///
/// `end` is where a needle - a `&str`, so valid UTF-8 that starts with a
/// character's first byte - matched, the `\r` before a `\n` it found, or the
/// end of the input. Each is a character boundary.
#[inline(always)]
unsafe fn take_to_hit<'a, Cx: crate::Ctx>(input: &mut ParseInputOf<'a, Cx>, end: usize) -> &'a str {
    // SAFETY: the caller's guarantee, see above.
    unsafe { take_on_boundary(input, end) }
}

/// `until(";" | "\n")` / `until(";" | line_ending)` - a terminator with two
/// or three fixed alternatives, found in one pass: `memchr2`/`memchr3` over
/// the alternatives' first bytes, then a check of the full string at each
/// candidate (winnow's tuple `find_slice`). `line_ending` contributes `\n`
/// and the one look back for `\r`.
///
/// The code generator calls this with two or three needles in total; one is
/// [`scan_to_literal`] / [`scan_to_line_ending`], and more than three take
/// the position-by-position path.
pub fn scan_to_any<'a, Cx: crate::Ctx, E>(
    lits: &'static [&'static str],
    line_ending: bool,
) -> impl FnMut(&mut ParseInputOf<'a, Cx>) -> Result<&'a str, ErrMode<E>> {
    // The needles are matched on as they stand rather than gathered into a
    // list with `\n` appended: that list was an allocation per call, and on
    // a grammar that reads short lines it cost more than the scan.
    move |input| {
        let hit = match (lits, line_ending) {
            ([], false) => None,
            ([], true) => input.find_slice("\n"),
            ([a], false) => input.find_slice(*a),
            ([a], true) => input.find_slice((*a, "\n")),
            ([a, b], false) => input.find_slice((*a, *b)),
            ([a, b, c], false) => input.find_slice((*a, *b, *c)),
            ([a, b], true) => input.find_slice((*a, *b, "\n")),
            _ => unreachable!("the code generator limits a scan set to three needles"),
        };
        let end = match hit {
            // The look back for `\r` cuts the input twice, each cut checked for
            // a character boundary; without `line_ending` it has nothing to
            // find, and the hit is the end (#23).
            Some(range) if !line_ending => range.start,
            Some(range) => {
                let n = range.start;
                let before = input.peek_slice(n);
                let at_newline = input.peek_slice(range.end).ends_with('\n') && range.len() == 1;
                if at_newline && before.ends_with('\r') {
                    n - 1
                } else {
                    n
                }
            }
            None => input.eof_offset(),
        };
        // SAFETY: the start of a needle's match (a `&str`), the `\r` before
        // the `\n` found, or the end of the input.
        Ok(unsafe { take_to_hit(input, end) })
    }
}

/// `until(";" | "\n")` and its kin when every needle is one byte (so ASCII):
/// [`scan_to_any`] with the search a [`FindBytes`] the generated code keeps in
/// a `static` per scan site, built on first use (ADR 24 §12b). `line_ending`
/// is one of the bytes, `\n`, and adds the look back for `\r`.
#[inline]
pub fn scan_to_bytes<'a, Cx: crate::Ctx, E, F: FindBytes>(
    find: &'static F,
    line_ending: bool,
) -> impl FnMut(&mut ParseInputOf<'a, Cx>) -> Result<&'a str, ErrMode<E>> {
    move |input| {
        let hay = rest(input).as_bytes();
        let end = match find.find(hay) {
            Some(n) if line_ending && n > 0 && hay[n] == b'\n' && hay[n - 1] == b'\r' => n - 1,
            Some(n) => n,
            None => hay.len(),
        };
        // SAFETY: `hay[end]` is one of the searcher's bytes, all ASCII, or the
        // `\r` before a `\n`; or `end` is the end of the input.
        Ok(unsafe { take_to_hit(input, end) })
    }
}

/// `until(t; max: n)` (ADR 31): the skip `scan`, which yields what it
/// consumed before `t`, as a condition - more than `n` bytes before `t` is
/// no match, and the next alternative is tried. The skip runs as it does
/// without the option and its length is compared after, so the option costs
/// a field that fits one compare.
///
/// In a stream a skip that reached the end of the window without finding
/// `t` grows with more input and stays too long, so the failure is settled;
/// only a needle of `longest` bytes that may begin before the end and run
/// past it could still make the field short enough, and that case says it
/// depends on the end ([`stream::touch`]).
#[inline]
pub fn until_max<B: Slice, Cx: crate::Ctx, E: ParserError<InputOf<B, Cx>>, P>(
    max: usize,
    longest: usize,
    mut scan: P,
) -> impl FnMut(&mut InputOf<B, Cx>) -> Result<B, ErrMode<E>>
where
    P: Parser<InputOf<B, Cx>, B, ErrMode<E>>,
{
    move |input| {
        let start = input.checkpoint();
        let out = scan.parse_next(input)?;
        let n = out.len_bytes();
        if n <= max {
            return Ok(out);
        }
        if input.eof_offset() == 0 && n < max + longest {
            stream::touch(input);
        }
        input.reset(&start);
        Err(ErrMode::Backtrack(E::from_input(input)))
    }
}

/// `until(t; keep: n)` (ADR 31): the skip `scan`, which yields what it
/// consumed before `t`, cut to its first `n` bytes. Always matches.
///
/// In a stream the field may be longer than the stream holds: a skip that
/// reached the end of the window without `t`, at least `n` bytes long, in a
/// step nothing before had left open, asks the stream to drop what follows
/// up to `t` unread ([`stream::Skip`]) - its head is in the window already,
/// and the step runs again over the kept bytes and what follows the drop.
/// `skip` is `None` where the drop cannot be made (a terminator the drop
/// does not look for); the stream then holds the field as it holds any.
#[inline]
pub fn until_keep<B: Slice, Cx: crate::Ctx, E: ParserError<InputOf<B, Cx>>, P>(
    keep: usize,
    skip: Option<&'static stream::Skip>,
    mut scan: P,
) -> impl FnMut(&mut InputOf<B, Cx>) -> Result<B, ErrMode<E>>
where
    P: Parser<InputOf<B, Cx>, B, ErrMode<E>>,
{
    move |input| {
        let clean = !input.state.cx().touched;
        let out = scan.parse_next(input)?;
        if let Some(spec) = skip {
            if clean
                && input.eof_offset() == 0
                && keep > 0
                && out.len_bytes() >= keep
                && input.state.cx().drops.as_ref().is_some_and(|d| d.can_skip)
            {
                let cx = input.state.cx_mut();
                if let Some(d) = cx.drops.as_mut() {
                    d.skip = Some(spec);
                }
                cx.touched = true;
            }
        }
        Ok(out.head(keep))
    }
}

/// `until(S) sep` repeated `n` times, where `sep` is one of the single bytes
/// of `S` and the until's value is not used (Nikaia #4532): one scan with the
/// set's searcher that counts the `sep`s and consumes the fields it found,
/// up to the first other byte of `S` or the end. Never fails; it yields how
/// many fields it consumed, and the generated code parses the rest of the run
/// as written, from the start of the field it stopped in, so a run that does
/// not hold `n` fields fails where and how the unfused one does.
#[inline]
pub fn fields<'a, Cx: crate::Ctx, E, F: FindBytes>(
    find: &'static F,
    sep: u8,
    n: usize,
) -> impl FnMut(&mut ParseInputOf<'a, Cx>) -> Result<usize, ErrMode<E>> {
    move |input| {
        let (end, m) = find.fields(rest(input).as_bytes(), sep, n);
        // SAFETY: `end` is 0 or just past `sep`, an ASCII byte: a character
        // boundary.
        unsafe { take_on_boundary(input, end) };
        Ok(m)
    }
}

/// How `parse_<rule>_pieces` runs the pieces of a `par_fold` rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Parallelism {
    /// No cut at all: the whole input, one parse. What `parse_<rule>()` does.
    Off,
    /// This many pieces.
    Pieces(usize),
    /// One piece per available core (`std::thread::available_parallelism`).
    #[default]
    Auto,
    /// Pieces cut near every `piece` bytes, as many as the input's length
    /// asks for, each claimed by a worker while the work runs; `order` says
    /// how their results are merged.
    Claimed {
        /// The size a piece is cut near, in bytes; `0` is read as `1`.
        piece: usize,
        /// Whether the results are merged in input order.
        order: Order,
    },
}

/// **How the results of a claimed parse are merged**: `Kept` in input order,
/// so the answer is the sequential parse's wherever the merge is associative;
/// `Any` into one result per worker, in whatever order the pieces end, for a
/// merge that also commutes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Order {
    /// Results merged in input order.
    #[default]
    Kept,
    /// One result per worker, pieces merged into it as they end.
    Any,
}

impl Parallelism {
    /// The number of pieces this asks for; `None` for [`Parallelism::Off`],
    /// and for [`Parallelism::Claimed`], whose count follows from the input's
    /// length ([`Parallelism::pieces_of`]).
    pub fn pieces(self) -> Option<usize> {
        match self {
            Parallelism::Off | Parallelism::Claimed { .. } => None,
            Parallelism::Pieces(n) => Some(n.max(1)),
            Parallelism::Auto => Some(
                std::thread::available_parallelism()
                    .map(|n| n.get())
                    .unwrap_or(1),
            ),
        }
    }

    /// The number of pieces an input of `len` bytes is cut into: `1` for
    /// [`Parallelism::Off`] and for empty input.
    pub fn pieces_of(self, len: usize) -> usize {
        match self {
            Parallelism::Claimed { piece, .. } => len.div_ceil(piece.max(1)).max(1),
            other => other.pieces().unwrap_or(1),
        }
    }

    /// Where piece `k` of `count` is cut near, before its seam is repaired.
    fn nominal(self, len: usize, count: usize, k: usize) -> usize {
        match self {
            Parallelism::Claimed { piece, .. } => k.saturating_mul(piece.max(1)).min(len),
            // `len * k` in `usize` would overflow before `len` does on a
            // 32-bit target; the quotient itself is at most `len`.
            _ => ((len as u128 * k as u128) / count.max(1) as u128) as usize,
        }
    }

    /// How the results are merged: `Kept` but where [`Parallelism::Claimed`]
    /// says otherwise.
    #[cfg_attr(not(feature = "rayon"), allow(dead_code))]
    fn order(self) -> Order {
        match self {
            Parallelism::Claimed { order, .. } => order,
            _ => Order::Kept,
        }
    }
}

/// Where a piece cut near `at` begins: just past the first `boundary` at or
/// after `at` - the seam repair - the start for `0`, the end where none
/// follows.
fn repaired(input: &[u8], boundary: &[u8], at: usize) -> usize {
    if at == 0 {
        return 0;
    }
    if at >= input.len() {
        return input.len();
    }
    let tail: &[u8] = &input[at..];
    tail.find_slice(boundary)
        .map_or(input.len(), |r| at + r.end)
}

/// The byte range of piece `k` of `count`: from its own repaired start to the
/// next piece's.
fn piece_range(
    input: &[u8],
    boundary: &[u8],
    how: Parallelism,
    count: usize,
    k: usize,
) -> std::ops::Range<usize> {
    let len = input.len();
    let start = repaired(input, boundary, how.nominal(len, count, k));
    let end = if k + 1 >= count {
        len
    } else {
        repaired(input, boundary, how.nominal(len, count, k + 1))
    };
    start..end.max(start)
}

/// The driver behind `parse_<rule>_pieces` on a `par_fold` rule: cut `input`
/// at `boundary` into the pieces `how` asks for, parse each under a context
/// from `new_context`, and fold the results with `merge`. A piece's error is
/// shifted to its offset in `input`, so it renders against the whole input.
///
/// **Pieces are claimed while the work runs**: each is a job of its own, and a
/// worker that is done takes the next, so a slow core holds back only the
/// piece it is on. A piece starts just past the first boundary at or after
/// where it is cut, so every frame lies in exactly one piece; a piece left
/// empty by a frame longer than it is not parsed.
///
/// **The failure reported is the first in the input**, under either order:
/// every piece is parsed, and of the failing pieces the first one's error is
/// returned - the one a parse in one go stops at.
///
/// `fast` and `diagnose` are the rule's parser instantiated with `EmptyError`
/// and with [`ParseError`]; each piece goes through [`entry_framed`], so a
/// failing piece is diagnosed from the item its fast pass stopped in.
///
/// With the `rayon` feature the pieces are parsed on rayon's current pool;
/// without it, in sequence - the same cut and the same answer, which is what
/// lets a test check the split without threads.
#[cfg(not(feature = "rayon"))]
pub fn fold_pieces<B, S, T, F, D, M, C>(
    input: B,
    boundary: &str,
    how: Parallelism,
    new_context: C,
    fast: F,
    diagnose: D,
    merge: M,
) -> Result<T, ParseError>
where
    S: Clone + std::fmt::Debug,
    C: Fn() -> crate::ParseContext<S>,
    B: Slice,
    F: Fn(&mut Input<B, S>) -> Result<T, ErrMode<EmptyError>>,
    D: Fn(&mut Input<B, S>) -> Result<T, ErrMode<ParseError>>,
    M: Fn(T, T) -> T,
{
    fold_pieces_counted(input, boundary, how, new_context, fast, diagnose, merge).map(|(v, _)| v)
}

/// [`fold_pieces`], with the number of items the fold accepted - what the
/// reader of a stream numbers the items of its next block from.
#[cfg(not(feature = "rayon"))]
pub fn fold_pieces_counted<B, S, T, F, D, M, C>(
    input: B,
    boundary: &str,
    how: Parallelism,
    new_context: C,
    fast: F,
    diagnose: D,
    merge: M,
) -> Result<(T, usize), ParseError>
where
    S: Clone + std::fmt::Debug,
    C: Fn() -> crate::ParseContext<S>,
    B: Slice,
    F: Fn(&mut Input<B, S>) -> Result<T, ErrMode<EmptyError>>,
    D: Fn(&mut Input<B, S>) -> Result<T, ErrMode<ParseError>>,
    M: Fn(T, T) -> T,
{
    let ranges = piece_ranges(input.as_bstr(), boundary, how);
    let mut acc: Option<T> = None;
    let mut items = 0;
    for r in ranges {
        let (v, n) = parse_piece(input.clone(), r, &new_context, &fast, &diagnose)
            .map_err(|e| renumber(e, items))?;
        items += n;
        acc = Some(match acc {
            Some(a) => merge(a, v),
            None => v,
        });
    }
    Ok((acc.expect("at least one piece"), items))
}

/// See the sequential definition; this one runs the pieces on rayon's
/// current pool - the global one, or the one it is called in
/// (`ThreadPool::install`), which is how a caller bounds the workers.
#[cfg(feature = "rayon")]
pub fn fold_pieces<B, S, T, F, D, M, C>(
    input: B,
    boundary: &str,
    how: Parallelism,
    new_context: C,
    fast: F,
    diagnose: D,
    merge: M,
) -> Result<T, ParseError>
where
    S: Clone + std::fmt::Debug,
    T: Send,
    C: Fn() -> crate::ParseContext<S> + Sync,
    B: Slice + Sync,
    F: Fn(&mut Input<B, S>) -> Result<T, ErrMode<EmptyError>> + Sync,
    D: Fn(&mut Input<B, S>) -> Result<T, ErrMode<ParseError>> + Sync,
    M: Fn(T, T) -> T + Sync,
{
    fold_pieces_counted(input, boundary, how, new_context, fast, diagnose, merge).map(|(v, _)| v)
}

/// [`fold_pieces`], with the number of items the fold accepted - what the
/// reader of a stream numbers the items of its next block from.
#[cfg(feature = "rayon")]
pub fn fold_pieces_counted<B, S, T, F, D, M, C>(
    input: B,
    boundary: &str,
    how: Parallelism,
    new_context: C,
    fast: F,
    diagnose: D,
    merge: M,
) -> Result<(T, usize), ParseError>
where
    S: Clone + std::fmt::Debug,
    T: Send,
    C: Fn() -> crate::ParseContext<S> + Sync,
    B: Slice + Sync,
    F: Fn(&mut Input<B, S>) -> Result<T, ErrMode<EmptyError>> + Sync,
    D: Fn(&mut Input<B, S>) -> Result<T, ErrMode<ParseError>> + Sync,
    M: Fn(T, T) -> T + Sync,
{
    use rayon::prelude::*;
    use std::sync::Mutex;

    let bytes = input.as_bstr();
    let count = match how {
        Parallelism::Off => 1,
        _ => how.pieces_of(bytes.len()),
    };
    if count == 1 || bytes.is_empty() {
        return parse_piece(
            input.clone(),
            0..bytes.len(),
            &new_context,
            &fast,
            &diagnose,
        );
    }
    let one = |k: usize| -> Option<(usize, ParsedPiece<T>)> {
        let range = piece_range(bytes, boundary.as_bytes(), how, count, k);
        if range.is_empty() {
            return None;
        }
        let start = range.start;
        Some((
            start,
            parse_piece(input.clone(), range, &new_context, &fast, &diagnose),
        ))
    };
    let claims = (0..count).into_par_iter().with_max_len(1);
    match how.order() {
        // **Merged in input order**: rayon's `reduce_with` joins neighbours,
        // and the earlier of two failures wins. The left side of a join is
        // every piece before the right one, so its count numbers the right
        // side's items.
        Order::Kept => claims
            .filter_map(one)
            .map(|(_, parsed)| parsed)
            .reduce_with(|a, b| match (a, b) {
                (Ok((a, n)), Ok((b, m))) => Ok((merge(a, b), n + m)),
                (Ok((_, n)), Err(e)) => Err(renumber(e, n)),
                (Err(e), _) => Err(e),
            })
            .expect("input that is not empty has a piece that is not"),
        // **One result per worker**: a piece's result is merged into the slot
        // of the thread that parsed it, with no lock held while `merge` runs.
        Order::Any => {
            let threads = rayon::current_num_threads().max(1);
            let slots: Vec<Mutex<Option<T>>> = (0..threads).map(|_| Mutex::new(None)).collect();
            let first: Mutex<Option<(usize, ParseError)>> = Mutex::new(None);
            // Where each piece began and how many items it had, to number
            // the items of the one that failed.
            let counts: Mutex<Vec<(usize, usize)>> = Mutex::new(Vec::new());
            claims.for_each(|k| match one(k) {
                None => {}
                Some((start, Err(e))) => {
                    let mut first = first.lock().unwrap_or_else(|p| p.into_inner());
                    if first.as_ref().is_none_or(|(at, _)| start < *at) {
                        *first = Some((start, e));
                    }
                }
                Some((start, Ok((mut v, n)))) => {
                    counts
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .push((start, n));
                    let slot = &slots[rayon::current_thread_index().unwrap_or(0) % threads];
                    loop {
                        let before = {
                            let mut put = slot.lock().unwrap_or_else(|p| p.into_inner());
                            match put.take() {
                                Some(before) => before,
                                None => {
                                    *put = Some(v);
                                    break;
                                }
                            }
                        };
                        v = merge(before, v);
                    }
                }
            });
            let counts = counts.into_inner().unwrap_or_else(|p| p.into_inner());
            if let Some((at, e)) = first.into_inner().unwrap_or_else(|p| p.into_inner()) {
                let before = counts.iter().filter(|(s, _)| *s < at).map(|(_, n)| n).sum();
                return Err(renumber(e, before));
            }
            let items = counts.iter().map(|(_, n)| n).sum();
            Ok((
                slots
                    .into_iter()
                    .filter_map(|m| m.into_inner().unwrap_or_else(|p| p.into_inner()))
                    .reduce(&merge)
                    .expect("input that is not empty has a piece that is not"),
                items,
            ))
        }
    }
}

/// An error of a piece whose items were numbered from 1, numbered as the
/// items of the whole input: `by` items came before the piece.
pub(crate) fn renumber(mut e: ParseError, by: usize) -> ParseError {
    if by == 0 || e.is_undiagnosed() {
        return e;
    }
    for r in &mut e.rule_stack {
        if let Some(n) = r
            .strip_prefix("item ")
            .and_then(|n| n.parse::<usize>().ok())
        {
            *r = format!("item {}", n + by);
        }
    }
    e
}

/// The byte ranges of the pieces `how` cuts `input` into that are not empty,
/// in input order; empty input is one empty piece.
#[cfg(not(feature = "rayon"))]
fn piece_ranges(input: &[u8], boundary: &str, how: Parallelism) -> Vec<std::ops::Range<usize>> {
    let count = match how {
        Parallelism::Off => 1,
        _ => how.pieces_of(input.len()),
    };
    if count == 1 || input.is_empty() {
        // One piece, the whole input - not the offsets `0..len` collected.
        return std::iter::once(0..input.len()).collect();
    }
    (0..count)
        .map(|k| piece_range(input, boundary.as_bytes(), how, count, k))
        .filter(|r| !r.is_empty())
        .collect()
}

/// A piece's value and the number of items its fold accepted, or its error.
type ParsedPiece<T> = Result<(T, usize), ParseError>;

fn parse_piece<B, S, T, F, D, C>(
    input: B,
    range: std::ops::Range<usize>,
    new_context: &C,
    fast: &F,
    diagnose: &D,
) -> ParsedPiece<T>
where
    S: Clone + std::fmt::Debug,
    C: Fn() -> crate::ParseContext<S>,
    B: Slice,
    F: Fn(&mut Input<B, S>) -> Result<T, ErrMode<EmptyError>>,
    D: Fn(&mut Input<B, S>) -> Result<T, ErrMode<ParseError>>,
{
    let start = range.start;
    let mut piece = Input {
        input: winnow::stream::LocatingSlice::new(input.piece(range)),
        state: new_context(),
    };
    // The fold writes how many items it accepted on its way out.
    entry_framed(&mut piece, fast, diagnose)
        .map(|v| (v, piece.state.fold.seen))
        .map_err(|mut e| {
            if !e.is_undiagnosed() {
                e.offset += start;
            }
            e
        })
}

/// The byte ranges of `n` pieces of `input`, each beginning right after a
/// `boundary` - the split behind `frames_<rule>()` on a `#[frame]` rule.
///
/// The input is divided into `n` equal byte ranges without looking at it.
/// Every piece but the first then moves its start forward to just past the
/// first boundary at or after that point, and ends where the next piece
/// starts; the last runs to the end. Hence:
///
/// * every frame lies in exactly one piece - the one that finds its *end*;
/// * a frame longer than a piece is not an error: the pieces whose repaired
///   start lands at or past their end come out empty, and the piece before
///   them parses through;
/// * input that does not end in a boundary still has its last frame in the
///   last piece, for the fold to accept or reject as the grammar says;
/// * `n == 0` is read as `1`, and empty input gives one empty piece.
///
/// The split works on bytes ([`frames_bytes`]); this is the `&str` view of
/// it. A valid UTF-8 boundary can only match at a character boundary, so
/// every range is one - a consequence of the input being `&str`, not a
/// constraint the split adds.
pub fn frames(input: &str, boundary: &str, n: usize) -> Vec<std::ops::Range<usize>> {
    frames_bytes(input.as_bytes(), boundary.as_bytes(), n)
}

/// [`frames`] on bytes: the split itself, with no notion of characters. A
/// text grammar cuts with [`frames`], a grammar that declares `input bytes;`
/// with this ([`bytes::frames`]) - ADR 25 D6.
pub fn frames_bytes(input: &[u8], boundary: &[u8], n: usize) -> Vec<std::ops::Range<usize>> {
    let n = n.max(1);
    let len = input.len();

    let mut starts = Vec::with_capacity(n + 1);
    starts.push(0);
    for k in 1..n {
        // `len * k` in `usize` would overflow before `len` does on a 32-bit
        // target; the quotient itself is at most `len`.
        let nominal = ((len as u128 * k as u128) / n as u128) as usize;
        let tail: &[u8] = &input[nominal..];
        let start = tail
            .find_slice(boundary)
            .map(|r| nominal + r.end)
            .unwrap_or(len);
        starts.push(start);
    }
    starts.push(len);

    starts.windows(2).map(|w| w[0]..w[1]).collect()
}

/// `peek(X)` and `not(X)`: what fails inside a lookahead is not recorded.
///
/// A lookahead consumes nothing and demands nothing - it asks whether `X` is
/// there, and an alternative whose lookahead says no simply does not apply.
/// Its failure is therefore not an expectation of the grammar at that
/// position, and recording it puts the *test* in the message instead of the
/// thing being tested. `peek(("{" digit))`, which tells a repetition bound
/// apart from a brace group, would otherwise report `expected a digit` for
/// every brace group that is not a bound.
///
/// The error is still returned, so the alternative fails as it always did.
/// Only the recording is suppressed, and only while the lookahead runs.
#[inline]
pub fn lookahead<'a, B: Slice, Cx: crate::Ctx, O, P, E: RtError<'a, Cx, B>>(
    mut p: P,
) -> impl FnMut(&mut InputOf<B, Cx>) -> Result<O, ErrMode<E>>
where
    P: Parser<InputOf<B, Cx>, O, ErrMode<E>>,
{
    move |input| {
        let outer = input.state.cx_mut().in_lookahead;
        input.state.cx_mut().in_lookahead = true;
        let r = p.parse_next(input);
        input.state.cx_mut().in_lookahead = outer;
        // The flag covers what is recorded *inside*; the mark covers the error
        // that comes back out, which an enclosing alternative would otherwise
        // record on its way past.
        match r {
            Err(ErrMode::Backtrack(e)) => Err(ErrMode::Backtrack(e.in_lookahead())),
            r => r,
        }
    }
}

/// One alternative of a rule, with its failure kept when it had **begun**.
///
/// `alt` keeps the first alternative that matches and throws away what the ones
/// before it found. Usually that is right - they failed where they started and
/// said nothing the `alt` does not already know. Where a *shorter* alternative
/// succeeds and a longer one failed after reading tokens, it is how the useful
/// message disappears: in `let xs = [1, 2`, `let` and `xs` each parse as an
/// expression statement, so the statement that would have said `expected
/// expression` at the `[` is abandoned and nothing at that position survives -
/// except the implicit whitespace skip, which is then the furthest thing that
/// failed and becomes the message.
///
/// Recording it is the treatment `x?` and `x*` already give a discarded error,
/// and the ranking decides afterwards whether it was worth reporting.
#[inline]
pub fn alternative<'a, B: Slice, Cx: crate::Ctx, O, P, E: RtError<'a, Cx, B>>(
    mut p: P,
) -> impl FnMut(&mut InputOf<B, Cx>) -> Result<O, ErrMode<E>>
where
    P: Parser<InputOf<B, Cx>, O, ErrMode<E>>,
{
    move |input| {
        let start = input.current_token_start();
        match p.parse_next(input) {
            Err(ErrMode::Backtrack(e)) => {
                e.record_if_begun(input.state.cx_mut(), start);
                Err(ErrMode::Backtrack(e))
            }
            r => r,
        }
    }
}

/// A set of bytes, one bit each - what an alternative can begin with.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct ByteSet(pub [u64; 4]);

impl ByteSet {
    #[inline]
    pub fn contains(&self, b: u8) -> bool {
        self.0[(b >> 6) as usize] & (1 << (b & 63)) != 0
    }
}

/// An alternative that the **fast pass** does not try where the next byte is
/// not one it can begin with. The code generator puts it only where every
/// match of the alternative begins at a byte from `set` (see
/// `winnow_grammar_model::first_bytes`), so not trying it changes nothing but
/// the cost of finding out. The diagnosing pass tries it regardless: an
/// alternative that was not tried would be missing from `expected one of: …`.
#[doc(hidden)]
#[inline]
pub fn first_byte<'a, B: Slice, Cx: crate::Ctx, O, P, E: RtError<'a, Cx, B>>(
    set: ByteSet,
    mut p: P,
) -> impl FnMut(&mut InputOf<B, Cx>) -> Result<O, ErrMode<E>>
where
    P: Parser<InputOf<B, Cx>, O, ErrMode<E>>,
{
    move |input| {
        if !E::RECORDING {
            let fits = match input.as_bstr().first() {
                Some(&b) => set.contains(b),
                None => false,
            };
            if !fits {
                return Err(ErrMode::Backtrack(E::from_input(input)));
            }
        }
        p.parse_next(input)
    }
}

/// Where a sequence with a cut `=>` begins its scope: the depth of the cut
/// stash, handed back to [`cut_end`].
///
/// Records made before the cut are set aside at [`commit`]; once the cut is
/// passed, a failure after it is the error, and they must not compete with
/// it. If the sequence succeeds they come back ([`cut_end`]): a later failure
/// that backtracks past the whole sequence may still be beaten by them.
#[doc(hidden)]
#[inline]
pub fn cut_begin<B: Slice, Cx: crate::Ctx>(input: &mut InputOf<B, Cx>) -> usize {
    input.state.cx_mut().cut_stash.len()
}

/// The cut `=>` itself: what is recorded so far is set aside.
///
/// A parser with output `()` that never fails, so it stands where the cut
/// stood in a sequence. It pushes an entry even when nothing was recorded
/// (`None`, always so under the fast pass): an entry on the stash is how a
/// stream step that ends tells that a cut is still open - see
/// `rt::stream`. The push reuses the stash's allocation.
#[doc(hidden)]
#[inline]
pub fn commit<B: Slice, Cx: crate::Ctx, E>(input: &mut InputOf<B, Cx>) -> Result<(), ErrMode<E>> {
    // Not `Vec::push`: its grow path takes `&mut Vec`, the stash's address
    // escapes, and len, capacity and pointer are reloaded from memory around
    // every commit in a hot loop. The cold grow takes the vector by value, so
    // the fast path keeps them in registers.
    let ctx = input.state.cx_mut();
    if ctx.cut_stash.len() == ctx.cut_stash.capacity() {
        let grown = commit_grow(core::mem::take(&mut ctx.cut_stash));
        // SAFETY: what `take` left is an empty vector without an allocation,
        // so overwriting it without dropping it leaks nothing - and keeps
        // the stash's address from `Vec`'s drop, out of line in another
        // codegen unit, which would make the whole input escape.
        unsafe { core::ptr::write(&mut ctx.cut_stash, grown) };
    }
    let f = ctx.furthest.take();
    let stash = &mut ctx.cut_stash;
    let len = stash.len();
    // SAFETY: `len < capacity` holds here, the check above grew the stash
    // otherwise, so slot `len` is allocated and unused.
    unsafe {
        stash.as_mut_ptr().add(len).write(f);
        stash.set_len(len + 1);
    }
    Ok(())
}

/// The grow path of [`commit`], out of line and by value.
#[cold]
#[inline(never)]
fn commit_grow(mut stash: Vec<Option<ParseError>>) -> Vec<Option<ParseError>> {
    stash.reserve(1);
    stash
}

/// The end of a cut scope: what [`commit`] set aside since `depth` competes
/// again.
#[doc(hidden)]
#[inline(always)]
pub fn cut_end<B: Slice, Cx: crate::Ctx>(input: &mut InputOf<B, Cx>, depth: usize) {
    // Under the fast pass, and wherever nothing was recorded before the cut,
    // the entries are `None`: popping them is all there is to do - usually
    // one, the scope's own cut.
    // Inline only the length test and the usual case, the scope's own `None`
    // on top: a pop loop written here had LLVM compute an element's address
    // before the test, which a scope that set nothing aside paid for. A
    // sequence with two cuts of its own leaves two entries and so takes the
    // call to `cut_end_pop`, as does the diagnosing pass with an error set
    // aside; neither is the common case.
    let stash = &mut input.state.cx_mut().cut_stash;
    let len = stash.len();
    if len > depth {
        // Tested as `len - 1 == depth`, so only `depth` stays live; and the
        // `None` is dropped by shortening the length, without the call `pop`
        // makes to drop what it took (`truncate`, which loops over what it
        // drops, costs 4 to 24 instructions an item more).
        if len - 1 == depth && matches!(stash.get(depth), Some(None)) {
            // SAFETY: slot `depth` is the last and holds `None`, which owns
            // nothing; forgetting it is dropping it.
            unsafe { stash.set_len(depth) };
        } else {
            // The cold call gets the entries above `depth` and the record
            // moved out of the context, not a pointer into the input: given
            // one, the input escapes, and a fold's loop over its local copy
            // ([`on_local_copy`]) keeps the parse position in memory and
            // writes it back after every token (Nikaia #3504). The entries
            // are on the heap; the vector itself is not handed over, since
            // only its length changes - handing it over and writing it back
            // had LLVM keep its address in a register on the fast path of
            // every `commit` in the loop, one instruction an item.
            let ctx = input.state.cx_mut();
            let furthest = ctx.furthest.take();
            // SAFETY: slots `depth..len` are initialised; the length drops
            // to `depth` first, so the call owns them and a panic in it
            // leaks what it did not reach, without dropping anything twice.
            let furthest = unsafe {
                ctx.cut_stash.set_len(depth);
                cut_end_pop(ctx.cut_stash.as_mut_ptr(), depth, len, furthest)
            };
            // Written back without the drop an assignment makes of what it
            // replaces, a `None`: that drop, out of line, made the input
            // escape again ([`commit`] does the same).
            // SAFETY: the field was taken above and holds nothing to drop.
            unsafe { core::ptr::write(&mut ctx.furthest, furthest) };
        }
    }
}

/// [`cut_end`] with entries past `depth`: drops the `None`s and merges what
/// was recorded into `furthest`, from the bottom entry up. Gets the `n`
/// entries at `above`, already cut off the stash, and the record by value,
/// so that no pointer into the input reaches it.
///
/// # Safety
///
/// `above` points to `n` initialised entries that nothing else owns or
/// drops any more.
#[cold]
#[inline(never)]
unsafe fn cut_end_pop(
    base: *mut Option<ParseError>,
    depth: usize,
    len: usize,
    furthest: Option<ParseError>,
) -> Option<ParseError> {
    let mut back = furthest;
    for i in depth..len {
        // SAFETY: entry `i` is initialised and owned by this call (see
        // above); each is read once.
        if let Some(f) = unsafe { base.add(i).read() } {
            back = Some(match back {
                Some(b) => f.merge(b),
                None => f,
            });
        }
    }
    back
}

/// Whose a cut failure is, as far as it was noted
/// ([`ParseContext::cut_by`](crate::ParseContext::cut_by)).
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CutBy {
    /// Nobody said.
    #[default]
    Unnoted,
    /// A `=>`'s, made of what failed behind it ([`cut`]).
    Arrow,
    /// A byte that is not UTF-8 ([`bytes::invalid_utf8`]).
    Utf8,
}

/// An element behind a cut `=>`: its backtrack is a cut failure, which no
/// alternative around it catches - winnow's `cut_err`, plus a note that the
/// cut is a `=>`'s, for the `recover(…)` it may stand in
/// ([`recover_noted`]). A cut failure of `p` itself passes as it is.
#[doc(hidden)]
#[inline(always)]
pub fn cut<B: Slice, Cx: crate::Ctx, O, E, P>(
    mut p: P,
) -> impl FnMut(&mut InputOf<B, Cx>) -> Result<O, ErrMode<E>>
where
    P: Parser<InputOf<B, Cx>, O, ErrMode<E>>,
{
    move |input| match p.parse_next(input) {
        Err(ErrMode::Backtrack(e)) => {
            input.state.cx_mut().cut_by = CutBy::Arrow;
            Err(ErrMode::Cut(e))
        }
        r => r,
    }
}

/// `p` as one cut scope - [`cut_begin`] before it, [`cut_end`] after it when
/// it succeeds.
#[doc(hidden)]
pub fn cut_scope<B: Slice, Cx: crate::Ctx, O, E, P>(
    mut p: P,
) -> impl FnMut(&mut InputOf<B, Cx>) -> Result<O, ErrMode<E>>
where
    P: Parser<InputOf<B, Cx>, O, ErrMode<E>>,
{
    move |input| {
        let depth = cut_begin(input);
        let v = p.parse_next(input)?;
        cut_end(input, depth);
        Ok(v)
    }
}

/// [`commit`] in a grammar without a `#[stream]` rule. The fast pass records
/// nothing, so there is nothing to set aside, and nobody asks whether a cut
/// is open: that is the question of a stream whose step ends. So only the
/// diagnosing pass keeps these books, here, in [`recorded_cut_begin`],
/// [`recorded_cut_end`] and [`recorded_cut_scope`].
#[doc(hidden)]
#[inline(always)]
pub fn recorded_commit<B: Slice, Cx: crate::Ctx, E: Diagnostics>(
    input: &mut InputOf<B, Cx>,
) -> Result<(), ErrMode<E>> {
    if E::RECORDING {
        return commit(input);
    }
    Ok(())
}

/// See [`recorded_commit`].
#[doc(hidden)]
#[inline(always)]
pub fn recorded_cut_begin<B: Slice, Cx: crate::Ctx, E: Diagnostics>(
    input: &mut InputOf<B, Cx>,
) -> usize {
    if E::RECORDING {
        return cut_begin(input);
    }
    0
}

/// See [`recorded_commit`].
#[doc(hidden)]
#[inline(always)]
pub fn recorded_cut_end<B: Slice, Cx: crate::Ctx, E: Diagnostics>(
    input: &mut InputOf<B, Cx>,
    depth: usize,
) {
    if E::RECORDING {
        cut_end(input, depth);
    }
}

/// [`cut_scope`] - see [`recorded_commit`].
#[doc(hidden)]
pub fn recorded_cut_scope<B: Slice, Cx: crate::Ctx, O, E: Diagnostics, P>(
    mut p: P,
) -> impl FnMut(&mut InputOf<B, Cx>) -> Result<O, ErrMode<E>>
where
    P: Parser<InputOf<B, Cx>, O, ErrMode<E>>,
{
    move |input| {
        let depth = recorded_cut_begin::<_, _, E>(input);
        let v = p.parse_next(input)?;
        recorded_cut_end::<_, _, E>(input, depth);
        Ok(v)
    }
}

/// `x?` - at most once. A failed attempt is **recorded**, not thrown away:
/// if the rule later fails at a shallower position or input is left over, it
/// is the better message.
pub fn opt_recording<'a, B: Slice, Cx: crate::Ctx, O, P, E: RtError<'a, Cx, B>>(
    mut p: P,
) -> impl FnMut(&mut InputOf<B, Cx>) -> Result<Option<O>, ErrMode<E>>
where
    P: Parser<InputOf<B, Cx>, O, ErrMode<E>>,
{
    move |input| {
        let cp = input.checkpoint();
        let start = input.current_token_start();
        match p.parse_next(input) {
            Ok(v) => Ok(Some(v)),
            Err(ErrMode::Backtrack(e)) => {
                e.keep(input.state.cx_mut(), start);
                input.reset(&cp);
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }
}

/// `x*` / `x+` - repetition with a minimum count. The reason why it did not
/// continue is recorded and carries the index of the attempted element
/// (`in item 3`). Below the minimum count it is the error itself.
///
/// The open-ended case of [`repeat_recording_bounded`].
pub fn repeat_recording<'a, B: Slice, Cx: crate::Ctx, O, P, E: RtError<'a, Cx, B>>(
    min: usize,
    p: P,
) -> impl FnMut(&mut InputOf<B, Cx>) -> Result<Vec<O>, ErrMode<E>>
where
    P: Parser<InputOf<B, Cx>, O, ErrMode<E>>,
{
    repeat_recording_bounded(min, None, p)
}

/// `x{n}` / `x{n,}` / `x{n,m}` - repetition with explicit bounds, collecting
/// the elements.
///
/// Greedy and possessive, like [`repeat_recording`]: it takes as many elements
/// as it can up to `max` and never gives one back to help a later pattern
/// match. Below `min` the element's own error is the failure; at `max` the
/// repetition simply stops, and whatever follows sees the rest of the input.
///
/// [`repeat_counting_bounded`] is the same loop for a repetition whose
/// elements nobody names. The two are written out separately on purpose:
/// threading the accumulator through a closure so that one body could serve
/// both cost the collecting form 35% (`benches/repetition.rs`), and this is
/// the form every bound repetition in every grammar runs.
pub fn repeat_recording_bounded<'a, B: Slice, Cx: crate::Ctx, O, P, E: RtError<'a, Cx, B>>(
    min: usize,
    max: Option<usize>,
    p: P,
) -> impl FnMut(&mut InputOf<B, Cx>) -> Result<Vec<O>, ErrMode<E>>
where
    P: Parser<InputOf<B, Cx>, O, ErrMode<E>>,
{
    repeat_collecting_bounded::<Vec<O>, B, Cx, O, P, E>(min, max, p)
}

/// [`repeat_recording_bounded`] collecting into any [`Collect`] `C` instead
/// of a `Vec` - what a bound repetition in a grammar that declares
/// `collect L;` calls, with `C = L<_>`.
///
/// This is the loop; [`repeat_recording_bounded`] is this one at
/// `C = Vec<O>`, and since `Collect`'s methods are static calls that inline,
/// the two compile to the same code (`benches/repetition.rs`, `collected`).
pub fn repeat_collecting_bounded<
    'a,
    C: Collect<O>,
    B: Slice,
    Cx: crate::Ctx,
    O,
    P,
    E: RtError<'a, Cx, B>,
>(
    min: usize,
    max: Option<usize>,
    mut p: P,
) -> impl FnMut(&mut InputOf<B, Cx>) -> Result<C, ErrMode<E>>
where
    P: Parser<InputOf<B, Cx>, O, ErrMode<E>>,
{
    // The bound as a plain number, tested once per element instead of an
    // `Option` unwrapped every time round.
    let cap = max.unwrap_or(usize::MAX);
    move |input| {
        let mut items = C::empty();
        loop {
            if items.len() >= cap {
                break;
            }
            let cp = input.checkpoint();
            let start = input.current_token_start();
            match p.parse_next(input) {
                Ok(v) => {
                    if input.current_token_start() == start {
                        // The element matched without consuming anything, so
                        // repeating it can never make progress and the loop
                        // has to stop - but not before the minimum is
                        // reached, or `{n}` would quietly hand back fewer
                        // than `n` items. An empty match still counts:
                        // `("a"?){3}` matches the empty input three times,
                        // and each push moves the count towards `min`, so
                        // this terminates.
                        if items.len() < min {
                            items.push(v);
                            continue;
                        }
                        input.reset(&cp);
                        break;
                    }
                    items.push(v);
                }
                Err(ErrMode::Backtrack(e)) => {
                    let e = e.item(items.len() + 1);
                    if items.len() < min {
                        return Err(ErrMode::Backtrack(e));
                    }
                    e.keep(input.state.cx_mut(), start);
                    input.reset(&cp);
                    break;
                }
                Err(ErrMode::Cut(e)) => return Err(ErrMode::Cut(e.item(items.len() + 1))),
                Err(e) => return Err(e),
            }
        }
        Ok(items)
    }
}

/// `x*` / `x+` with no binding, and `count(x)`: the repetition of
/// [`repeat_recording`], answering with how many elements there were instead
/// of with the elements.
///
/// The grammar has already said the elements are not wanted - it named none -
/// and over a large input holding them is the memory cost, not the parse. That
/// is the same reason [`fold_recording`] exists.
/// `tests/repetition_memory_test.rs` pins the memory; `benches/repetition.rs`
/// measures the time, which on a short repetition is about half.
///
/// The loop is [`repeat_recording_bounded`]'s, with the `Vec` replaced by a
/// counter - see the note there on why it is written out twice.
pub fn repeat_counting<'a, B: Slice, Cx: crate::Ctx, O, P, E: RtError<'a, Cx, B>>(
    min: usize,
    p: P,
) -> impl FnMut(&mut InputOf<B, Cx>) -> Result<usize, ErrMode<E>>
where
    P: Parser<InputOf<B, Cx>, O, ErrMode<E>>,
{
    repeat_counting_bounded(min, None, p)
}

/// The bounded form of [`repeat_counting`].
pub fn repeat_counting_bounded<'a, B: Slice, Cx: crate::Ctx, O, P, E: RtError<'a, Cx, B>>(
    min: usize,
    max: Option<usize>,
    mut p: P,
) -> impl FnMut(&mut InputOf<B, Cx>) -> Result<usize, ErrMode<E>>
where
    P: Parser<InputOf<B, Cx>, O, ErrMode<E>>,
{
    // The bound as a plain number, tested once per element instead of an
    // `Option` unwrapped every time round.
    let cap = max.unwrap_or(usize::MAX);
    move |input| {
        let mut seen = 0usize;
        loop {
            if seen >= cap {
                break;
            }
            let cp = input.checkpoint();
            let start = input.current_token_start();
            match p.parse_next(input) {
                Ok(_) => {
                    if input.current_token_start() == start {
                        if seen < min {
                            seen += 1;
                            continue;
                        }
                        input.reset(&cp);
                        break;
                    }
                    seen += 1;
                }
                Err(ErrMode::Backtrack(e)) => {
                    let e = e.item(seen + 1);
                    if seen < min {
                        return Err(ErrMode::Backtrack(e));
                    }
                    e.keep(input.state.cx_mut(), start);
                    input.reset(&cp);
                    break;
                }
                Err(ErrMode::Cut(e)) => return Err(ErrMode::Cut(e.item(seen + 1))),
                Err(e) => return Err(e),
            }
        }
        Ok(seen)
    }
}

/// `dec<T>(p)` - the text `p` matched, read as a `T`.
///
/// Not a faster way to parse a number: measured, it is what
/// [`repeat_recording_bounded`]'s text plus a fold in an action costs
/// (`benches/repetition.rs`). It is here so that the fold is not written out
/// at every numeric field, and because a value the format does not fit
/// becomes a parse error with the reason attached rather than a silent wrap.
///
/// The reason is why this is not winnow's `parse_to`: that discards the
/// `FromStr` error and reports a bare position, so "number too large to fit
/// in target type" would be lost.
///
/// What `p` recorded on the way does not compete with that reason: every run
/// of digits ends in a digit it did not find, one character further than the
/// number that does not fit, and "expected a digit" there was the message.
pub fn dec<'a, Cx, T, P, E>(
    mut p: P,
) -> impl FnMut(&mut ParseInputOf<'a, Cx>) -> Result<T, ErrMode<E>>
where
    Cx: crate::Ctx,
    T: std::str::FromStr,
    T::Err: std::fmt::Display,
    P: Parser<ParseInputOf<'a, Cx>, &'a str, ErrMode<E>>,
    E: RtError<'a, Cx>,
{
    // Each step asks for itself whether the pass records: a function that
    // the fast pass shares cost it 1 to 12 instructions a number.
    move |input| {
        let cp = input.checkpoint();
        let before = if E::RECORDING { set_aside(input) } else { None };
        let text = match p.parse_next(input) {
            Ok(text) => text,
            Err(e) => {
                // Behind a cut of `p`'s own they do not compete.
                if E::RECORDING && matches!(e, ErrMode::Backtrack(_)) {
                    rejoin(input, before);
                }
                return Err(e);
            }
        };
        match text.parse::<T>() {
            Ok(v) => {
                if E::RECORDING {
                    rejoin(input, before);
                }
                Ok(v)
            }
            Err(e) => {
                // The number is the whole of what was matched, so the error
                // belongs at its start, not after it.
                input.reset(&cp);
                if E::RECORDING {
                    input.state.cx_mut().furthest = before;
                }
                Err(ErrMode::Backtrack(E::external(input, e)))
            }
        }
    }
}

/// [`dec`] over a run of one ASCII class, which records nothing that could
/// compete with the reason.
pub fn dec_run<'a, Cx, T, P, E>(
    mut p: P,
) -> impl FnMut(&mut ParseInputOf<'a, Cx>) -> Result<T, ErrMode<E>>
where
    Cx: crate::Ctx,
    T: std::str::FromStr,
    T::Err: std::fmt::Display,
    P: Parser<ParseInputOf<'a, Cx>, &'a str, ErrMode<E>>,
    E: RtError<'a, Cx>,
{
    move |input| {
        let cp = input.checkpoint();
        let text = p.parse_next(input)?;
        match text.parse::<T>() {
            Ok(v) => Ok(v),
            Err(e) => {
                input.reset(&cp);
                Err(ErrMode::Backtrack(E::external(input, e)))
            }
        }
    }
}

/// The records made so far, set aside: they are joined with what is recorded
/// next ([`rejoin`]) or put back in its place.
#[inline]
fn set_aside<B: Slice, Cx: crate::Ctx>(input: &mut InputOf<B, Cx>) -> Option<ParseError> {
    input.state.cx_mut().furthest.take()
}

/// The records [`set_aside`] took compete with the ones made since.
#[inline]
fn rejoin<B: Slice, Cx: crate::Ctx>(input: &mut InputOf<B, Cx>, before: Option<ParseError>) {
    if let Some(b) = before {
        let cx = input.state.cx_mut();
        cx.furthest = Some(match cx.furthest.take() {
            Some(f) => b.merge(f),
            None => b,
        });
    }
}

/// `fold(pattern, init, step)` - a repetition that threads an accumulator
/// instead of collecting.
///
/// Identical to [`repeat_recording`] in how it handles progress, backtracking
/// and error recording; the difference is that nothing is ever pushed into a
/// `Vec`. That matters when the number of items is large enough that the
/// collection, not the parse, is the memory cost - a log or data file with
/// millions of records is summarised in constant space.
pub fn fold_recording<'a, B: Slice, Cx, O, Acc, P, I, F, E>(
    min: usize,
    may_be_empty: bool,
    p: P,
    init: I,
    step: F,
) -> impl FnMut(&mut InputOf<B, Cx>) -> Result<Acc, ErrMode<E>>
where
    Cx: crate::Ctx,
    P: Parser<InputOf<B, Cx>, O, ErrMode<E>>,
    I: FnMut() -> Acc,
    F: FnMut(Acc, O) -> Acc,
    E: RtError<'a, Cx, B>,
{
    fold_impl(min, may_be_empty, p, init, step, false)
}

/// The fold in the body of a `par_fold` rule: [`fold_recording`] that also
/// leaves a trail. On every exit it writes where it stopped and how many
/// items it had accepted into [`ParseContext::fold`](crate::ParseContext::fold),
/// and it numbers its items from `fold.base` - so that a replay of the tail
/// of an input (see [`entry_framed`]) reports `in item 4711`, not `item 1`.
pub fn par_fold_recording<'a, B: Slice, Cx, O, Acc, P, I, F, E>(
    min: usize,
    may_be_empty: bool,
    p: P,
    init: I,
    step: F,
) -> impl FnMut(&mut InputOf<B, Cx>) -> Result<Acc, ErrMode<E>>
where
    Cx: crate::Ctx,
    P: Parser<InputOf<B, Cx>, O, ErrMode<E>>,
    I: FnMut() -> Acc,
    F: FnMut(Acc, O) -> Acc,
    E: RtError<'a, Cx, B>,
{
    fold_impl(min, may_be_empty, p, init, step, true)
}

/// [`fold_recording`] whose step changes the accumulator in place,
/// `|acc: &mut Acc, item| …`, the form the macro picks for a step whose first
/// parameter is written `&mut` (ADR 24 §11). A step that takes the
/// accumulator and hands it back moves it in and out once per item, which for
/// an accumulator that holds a table is a copy each way the optimiser does not
/// remove; this one never moves it.
pub fn fold_in_place_recording<'a, B: Slice, Cx, O, Acc, P, I, F, E>(
    min: usize,
    may_be_empty: bool,
    p: P,
    init: I,
    step: F,
) -> impl FnMut(&mut InputOf<B, Cx>) -> Result<Acc, ErrMode<E>>
where
    Cx: crate::Ctx,
    P: Parser<InputOf<B, Cx>, O, ErrMode<E>>,
    I: FnMut() -> Acc,
    F: FnMut(&mut Acc, O),
    E: RtError<'a, Cx, B>,
{
    fold_in_place_impl(min, may_be_empty, p, init, step, false)
}

/// [`par_fold_recording`] with an in-place step, as [`fold_in_place_recording`].
pub fn par_fold_in_place_recording<'a, B: Slice, Cx, O, Acc, P, I, F, E>(
    min: usize,
    may_be_empty: bool,
    p: P,
    init: I,
    step: F,
) -> impl FnMut(&mut InputOf<B, Cx>) -> Result<Acc, ErrMode<E>>
where
    Cx: crate::Ctx,
    P: Parser<InputOf<B, Cx>, O, ErrMode<E>>,
    I: FnMut() -> Acc,
    F: FnMut(&mut Acc, O),
    E: RtError<'a, Cx, B>,
{
    fold_in_place_impl(min, may_be_empty, p, init, step, true)
}

/// Where the item that `cp` was taken before began: the input is put back
/// at `cp` for the reading and then where it was.
macro_rules! fold_start {
    ($input:ident, $cp:ident) => {{
        let now = $input.checkpoint();
        $input.reset(&$cp);
        let at = $input.current_token_start();
        $input.reset(&now);
        at
    }};
}

/// The loop of every fold, around one line that differs: how an accepted item
/// reaches the accumulator. A macro rather than a function generic over the
/// step, because the by-value step cannot be expressed through an in-place
/// one without moving the accumulator - the very cost the in-place form is
/// there to avoid.
///
/// Without `$cap` and `$sep` the plain fold: a loop that parses one item
/// after the other. With them, every item after the first is preceded by
/// `$sep`; a separator and the item after it stand or fall together: if
/// either backtracks, the fold ends before the separator, so a trailing one
/// is left to whatever follows. The fold stops after `$cap` items. Fewer
/// than `$min` items is the failure of item `seen + 1`.
///
/// `$guard` (each entry's `may_be_empty`) is whether the item can match the
/// empty input; the macro crate passes `false` only where its analysis
/// (`analysis::consuming_rules`) shows every match consumes. Only then is the
/// zero-progress guard left out, which saves the `par_fold` of
/// `examples/1brc.nika` about 5 instructions an item.
///
/// Two arms and not one with [`no_sep`] and `usize::MAX` for the plain fold:
/// the separator's branch, even folded away, costs the plain fold 2
/// instructions per item and the fold of a `par_fold` 6 (callgrind,
/// `examples/stream_profile.rs`).
macro_rules! fold_loop {
    ($input:ident, $min:ident, $guard:ident, $p:ident, $init:ident, $tracked:ident, |$acc:ident, $v:ident| $step:expr) => {
        fold_loop!(@body $input, $min, $guard, $init, $tracked, |$acc, $v| $step, seen, [loop], $p.parse_next($input))
    };
    ($input:ident, $min:ident, $guard:ident, $cap:ident, $sep:ident, $p:ident, $init:ident, $tracked:ident, |$acc:ident, $v:ident| $step:expr) => {
        fold_loop!(@body $input, $min, $guard, $init, $tracked, |$acc, $v| $step, seen, [while seen < $cap], {
            let sep = if seen == 0 {
                Ok(())
            } else {
                $sep.parse_next($input).map(|_| ())
            };
            match sep {
                Ok(()) => $p.parse_next($input),
                Err(e) => Err(e),
            }
        })
    };
    (@body $input:ident, $min:ident, $guard:ident, $init:ident, $tracked:ident, |$acc:ident, $v:ident| $step:expr, $seen:ident, [$($head:tt)*], $item:expr) => {{
        let mut $acc = $init();
        let mut $seen = 0usize;
        let base = if $tracked { $input.state.cx_mut().fold.base } else { 0 };
        // Where the fold stopped, for the replay - see `FoldProgress`.
        let stopped = |input: &mut InputOf<B, Cx>, seen: usize, at: usize| {
            if $tracked {
                input.state.cx_mut().fold.seen = seen;
                input.state.cx_mut().fold.at = at;
            }
        };
        $($head)* {
            let cp = $input.checkpoint();
            // An item that can never match the empty input (`$guard` false)
            // needs no zero-progress guard, and then not even the position
            // the guard compares with: the failure paths, which run once per
            // fold, take it from the checkpoint instead.
            let start = if $guard { $input.current_token_start() } else { 0 };
            let item = $item;
            match item {
                Ok($v) => {
                    // Zero-progress guard: otherwise the loop spins forever
                    // when the element matches without consuming anything.
                    if $guard && $input.current_token_start() == start {
                        $input.reset(&cp);
                        stopped($input, $seen, start);
                        break;
                    }
                    $step;
                    $seen += 1;
                }
                Err(ErrMode::Backtrack(e)) => {
                    let start = if $guard { start } else { fold_start!($input, cp) };
                    let e = e.item(base + $seen + 1);
                    stopped($input, $seen, start);
                    if $seen < $min {
                        return Err(ErrMode::Backtrack(e));
                    }
                    e.keep($input.state.cx_mut(), start);
                    $input.reset(&cp);
                    break;
                }
                Err(e) => {
                    let start = if $guard { start } else { fold_start!($input, cp) };
                    stopped($input, $seen, start);
                    // A cut leaving the item is numbered as a backtrack
                    // leaving it is.
                    return Err(match e {
                        ErrMode::Cut(e) => ErrMode::Cut(e.item(base + $seen + 1)),
                        e => e,
                    });
                }
            }
        }
        Ok($acc)
    }};
}

/// The separator of a fold written without `sep =`: it matches the empty
/// input, so the items follow each other directly.
#[inline(always)]
pub fn no_sep<B: Slice, Cx, E>(_: &mut InputOf<B, Cx>) -> Result<(), ErrMode<E>> {
    Ok(())
}

fn fold_impl<'a, B: Slice, Cx, O, Acc, P, I, F, E>(
    min: usize,
    may_be_empty: bool,
    mut p: P,
    mut init: I,
    mut step: F,
    tracked: bool,
) -> impl FnMut(&mut InputOf<B, Cx>) -> Result<Acc, ErrMode<E>>
where
    Cx: crate::Ctx,
    P: Parser<InputOf<B, Cx>, O, ErrMode<E>>,
    I: FnMut() -> Acc,
    F: FnMut(Acc, O) -> Acc,
    E: RtError<'a, Cx, B>,
{
    move |input| {
        on_local_copy(input, |input| {
            fold_loop!(input, min, may_be_empty, p, init, tracked, |acc, v| acc =
                step(acc, v))
        })
    }
}

fn fold_in_place_impl<'a, B: Slice, Cx, O, Acc, P, I, F, E>(
    min: usize,
    may_be_empty: bool,
    mut p: P,
    mut init: I,
    mut step: F,
    tracked: bool,
) -> impl FnMut(&mut InputOf<B, Cx>) -> Result<Acc, ErrMode<E>>
where
    Cx: crate::Ctx,
    P: Parser<InputOf<B, Cx>, O, ErrMode<E>>,
    I: FnMut() -> Acc,
    F: FnMut(&mut Acc, O),
    E: RtError<'a, Cx, B>,
{
    move |input| {
        on_local_copy(input, |input| {
            fold_loop!(input, min, may_be_empty, p, init, tracked, |acc, v| step(
                &mut acc, v
            ))
        })
    }
}

/// Runs `f` on a local copy of the input and moves it back afterwards.
///
/// Around every fold loop (`fold_impl`, `fold_in_place_impl`,
/// `fold_bounded`, `fold_in_place_bounded`, and so every entry of a fold and
/// a `par_fold`): the input arrives behind a pointer that the cold paths
/// of the whole parse hand on (error constructors, `record`), so LLVM keeps
/// it in memory and writes the position back after every token. The copy is
/// a fresh local whose address only the inlined loop sees; LLVM keeps the
/// position in registers and writes it back once, when the loop ends. The
/// copy itself costs nothing measurable: a fold of one to three items per
/// row counts the same or fewer instructions than without it.
///
/// If `f` unwinds, only the state is moved back and the input keeps the
/// position from before the loop: the slice is a plain `&str` or `&[u8]`
/// (`Slice` is sealed), so the old one is still valid, and an unwind needs
/// nothing but the state kept alive, not the position.
#[inline(always)]
fn on_local_copy<B: Slice, Cx, R>(
    outer: &mut InputOf<B, Cx>,
    f: impl FnOnce(&mut InputOf<B, Cx>) -> R,
) -> R {
    struct MoveBack<'o, B: Slice, Cx> {
        outer: &'o mut InputOf<B, Cx>,
        local: core::mem::ManuallyDrop<InputOf<B, Cx>>,
    }
    impl<B: Slice, Cx> Drop for MoveBack<'_, B, Cx> {
        #[inline(always)]
        fn drop(&mut self) {
            // SAFETY: the state's bits were moved out of `outer` into
            // `local` without being dropped; they go back exactly once,
            // here, over the stale copy, which is not dropped either. The
            // rest of `local` is a slice without drop glue.
            unsafe { core::ptr::write(&mut self.outer.state, core::ptr::read(&self.local.state)) }
        }
    }
    // SAFETY: from here on `local` owns the bits read out of `*outer`;
    // `*outer` is only written again: whole by the write after `f`, or, if
    // `f` unwinds, its state by `MoveBack::drop`.
    let local = core::mem::ManuallyDrop::new(unsafe { core::ptr::read(outer) });
    let mut guard = MoveBack { outer, local };
    let r = f(&mut guard.local);
    let mut guard = core::mem::ManuallyDrop::new(guard);
    // SAFETY: as in `MoveBack::drop`, now for the whole input; `guard` is
    // not dropped, so this is the only move back.
    unsafe { core::ptr::write(&mut *guard.outer, core::ptr::read(&*guard.local)) };
    r
}

/// `fold(item, init, step, sep = …, min = …, max = …)`: [`fold_recording`]
/// with a separator between the items (pass [`no_sep`] for none), at least
/// `min` items and at most `max`. A separator is consumed only together with
/// the item after it.
pub fn fold_bounded<'a, B: Slice, Cx, O, SO, Acc, Q, P, I, F, E>(
    min: usize,
    may_be_empty: bool,
    max: Option<usize>,
    mut sep: Q,
    mut p: P,
    mut init: I,
    mut step: F,
) -> impl FnMut(&mut InputOf<B, Cx>) -> Result<Acc, ErrMode<E>>
where
    Cx: crate::Ctx,
    Q: Parser<InputOf<B, Cx>, SO, ErrMode<E>>,
    P: Parser<InputOf<B, Cx>, O, ErrMode<E>>,
    I: FnMut() -> Acc,
    F: FnMut(Acc, O) -> Acc,
    E: RtError<'a, Cx, B>,
{
    let cap = max.unwrap_or(usize::MAX);
    let tracked = false;
    move |input| {
        on_local_copy(input, |input| {
            fold_loop!(
                input,
                min,
                may_be_empty,
                cap,
                sep,
                p,
                init,
                tracked,
                |acc, v| acc = step(acc, v)
            )
        })
    }
}

/// [`fold_bounded`] with an in-place step, as [`fold_in_place_recording`].
pub fn fold_in_place_bounded<'a, B: Slice, Cx, O, SO, Acc, Q, P, I, F, E>(
    min: usize,
    may_be_empty: bool,
    max: Option<usize>,
    mut sep: Q,
    mut p: P,
    mut init: I,
    mut step: F,
) -> impl FnMut(&mut InputOf<B, Cx>) -> Result<Acc, ErrMode<E>>
where
    Cx: crate::Ctx,
    Q: Parser<InputOf<B, Cx>, SO, ErrMode<E>>,
    P: Parser<InputOf<B, Cx>, O, ErrMode<E>>,
    I: FnMut() -> Acc,
    F: FnMut(&mut Acc, O),
    E: RtError<'a, Cx, B>,
{
    let cap = max.unwrap_or(usize::MAX);
    let tracked = false;
    move |input| {
        on_local_copy(input, |input| {
            fold_loop!(
                input,
                min,
                may_be_empty,
                cap,
                sep,
                p,
                init,
                tracked,
                |acc, v| step(&mut acc, v)
            )
        })
    }
}

/// A labelled alternative (`# "…"`). If it fails at its starting position,
/// its name counts as the expectation instead of the internal message:
/// ``expected `(` `` becomes `expected function argument`. If it made
/// progress, its own message is the more informative one and stays.
pub fn labelled<'a, B: Slice, Cx: crate::Ctx, O, P, E: RtError<'a, Cx, B>>(
    label: &'static str,
    mut p: P,
) -> impl FnMut(&mut InputOf<B, Cx>) -> Result<O, ErrMode<E>>
where
    P: Parser<InputOf<B, Cx>, O, ErrMode<E>>,
{
    move |input| {
        let start = input.current_token_start();
        match p.parse_next(input) {
            Err(ErrMode::Backtrack(e)) => Err(ErrMode::Backtrack(e.labelled(start, label))),
            r => r,
        }
    }
}

/// `intern(p)` and `ident`, for a grammar that declared an `interner` - ADR 22.
///
/// The same combinator as [`intern`], reaching the interner the grammar named
/// instead of the one in the context. It does *not* go through the context's
/// lookup cache: that cache belongs to the built-in interner, which it knows
/// how to invalidate; a declared interner caches as it sees fit, and the
/// interesting ones - a direct-index table whose slot number is the identity -
/// have nothing a cache would add.
pub fn intern_in<'a, I, Cx, O, P, E>(
    mut p: P,
) -> impl FnMut(&mut ParseInputOf<'a, Cx>) -> Result<crate::Symbol, ErrMode<E>>
where
    I: crate::Interner,
    Cx: crate::Ctx,
    Cx::State: crate::InternerOf<I>,
    O: AsRef<str>,
    P: Parser<ParseInputOf<'a, Cx>, O, ErrMode<E>>,
{
    move |input| {
        let text = p.parse_next(input)?;
        Ok(
            crate::InternerOf::<I>::interner(&mut input.state.cx_mut().user_state)
                .intern(text.as_ref()),
        )
    }
}

/// `recover(body, sync)` - run `body`, and on failure skip to `sync` and carry
/// on, keeping what went wrong.
///
/// `alt((body.map(Some), (skip, sync).map(|_| None)))` was the shape before,
/// and it threw the body's error away where it was produced. Writing the two
/// branches out keeps it: the count goes into the context in both passes, the
/// error itself when the diagnosing engine is the one running.
///
/// A **cut** `=>` inside the body commits within the body: past it no
/// alternative of the body is tried, and the failure is what is recovered
/// from. A byte that is not UTF-8 ends the parse here as anywhere.
///
/// So does an action that returns `ErrMode::Cut` itself, which refuses what
/// was matched rather than fail to match it.
///
/// Three functions, for what the body reaches
/// (`winnow_grammar_model::recover`): this one where there is no `=>` in it,
/// so that no cut failure is one to recover from; [`recover_cut`]; and
/// [`recover_noted`]. With a closure for the value of a failed body, it is
/// `recover_with`.
pub fn recover_recording<'a, B: Slice, Cx, O, Skipped, Synced, Bo, K, Y, E>(
    mut body: Bo,
    mut skip: K,
    mut sync: Y,
) -> impl FnMut(&mut InputOf<B, Cx>) -> Result<Option<O>, ErrMode<E>>
where
    Cx: crate::Ctx,
    Bo: Parser<InputOf<B, Cx>, O, ErrMode<E>>,
    K: Parser<InputOf<B, Cx>, Skipped, ErrMode<E>>,
    Y: Parser<InputOf<B, Cx>, Synced, ErrMode<E>>,
    E: RtError<'a, Cx, B>,
{
    move |input| {
        let cp = input.checkpoint();
        match body.parse_next(input) {
            Ok(v) => Ok(Some(v)),
            Err(ErrMode::Backtrack(e)) => {
                input.reset(&cp);
                resynchronize(&mut skip, &mut sync, input, e)
            }
            Err(e) => Err(e),
        }
    }
}

/// [`recover_recording`] over a body with a cut `=>`, where no action may end
/// the parse with a cut of its own: every cut failure is recovered from but
/// that of a byte that is not UTF-8. `books`: the grammar has a `#[stream]`
/// rule, and its fast pass keeps the cut stash too ([`recorded_commit`]).
pub fn recover_cut<'a, B: Slice, Cx, O, Skipped, Synced, Bo, K, Y, E>(
    mut body: Bo,
    mut skip: K,
    mut sync: Y,
    books: bool,
) -> impl FnMut(&mut InputOf<B, Cx>) -> Result<Option<O>, ErrMode<E>>
where
    Cx: crate::Ctx,
    Bo: Parser<InputOf<B, Cx>, O, ErrMode<E>>,
    K: Parser<InputOf<B, Cx>, Skipped, ErrMode<E>>,
    Y: Parser<InputOf<B, Cx>, Synced, ErrMode<E>>,
    E: RtError<'a, Cx, B>,
{
    move |input| {
        recover::<false, _, _, _, _, _, _, _, _, _>(&mut body, &mut skip, &mut sync, input, books)
    }
}

/// [`recover_cut`] where an action in the body may: only a cut that says it is
/// a `=>`'s ([`cut`]) is recovered from.
pub fn recover_noted<'a, B: Slice, Cx, O, Skipped, Synced, Bo, K, Y, E>(
    mut body: Bo,
    mut skip: K,
    mut sync: Y,
    books: bool,
) -> impl FnMut(&mut InputOf<B, Cx>) -> Result<Option<O>, ErrMode<E>>
where
    Cx: crate::Ctx,
    Bo: Parser<InputOf<B, Cx>, O, ErrMode<E>>,
    K: Parser<InputOf<B, Cx>, Skipped, ErrMode<E>>,
    Y: Parser<InputOf<B, Cx>, Synced, ErrMode<E>>,
    E: RtError<'a, Cx, B>,
{
    move |input| {
        recover::<true, _, _, _, _, _, _, _, _, _>(&mut body, &mut skip, &mut sync, input, books)
    }
}

#[inline(always)]
fn recover<'a, const NOTED: bool, B: Slice, Cx, O, Skipped, Synced, Bo, K, Y, E>(
    body: &mut Bo,
    skip: &mut K,
    sync: &mut Y,
    input: &mut InputOf<B, Cx>,
    books: bool,
) -> Result<Option<O>, ErrMode<E>>
where
    Cx: crate::Ctx,
    Bo: Parser<InputOf<B, Cx>, O, ErrMode<E>>,
    K: Parser<InputOf<B, Cx>, Skipped, ErrMode<E>>,
    Y: Parser<InputOf<B, Cx>, Synced, ErrMode<E>>,
    E: RtError<'a, Cx, B>,
{
    let cp = input.checkpoint();
    // Whether this pass keeps the cut stash ([`recorded_commit`]).
    let books = books || E::RECORDING;
    let depth = if books { cut_begin(input) } else { 0 };
    // Text cannot fail by a byte that is not UTF-8.
    if NOTED || !B::TEXT {
        input.state.cx_mut().cut_by = CutBy::Unnoted;
    }
    if !E::RECORDING && !NOTED {
        // A cut or not, the failure carries nothing: skip.
        match body.parse_next(input) {
            Ok(v) => return Ok(Some(v)),
            Err(e) if !B::TEXT && input.state.cx().cut_by == CutBy::Utf8 => return Err(e),
            Err(e) if depth::passed::<_, _, E>(input) => return Err(e),
            Err(_) => {}
        }
        input.reset(&cp);
        if books {
            input.state.cx_mut().cut_stash.truncate(depth);
        }
        let e = E::from_input(input);
        return resynchronize(skip, sync, input, e);
    }
    let e = match body.parse_next(input) {
        Ok(v) => return Ok(Some(v)),
        Err(e) if depth::passed::<_, _, E>(input) => return Err(e),
        Err(ErrMode::Backtrack(e)) => e,
        Err(ErrMode::Cut(e))
            if match input.state.cx().cut_by {
                CutBy::Arrow => true,
                CutBy::Unnoted => !NOTED,
                CutBy::Utf8 => B::TEXT,
            } =>
        {
            // What was recorded since the cut may have got further than
            // the failure that came out, as at the end of a parse
            // ([`finish`]); what the body's cuts set aside competes again
            // outside it.
            input.state.cx_mut().cut_by = CutBy::Unnoted;
            let e = if E::RECORDING {
                let p = e
                    .into_parse_error()
                    .unwrap_or_else(|| ParseError::from_stream(input));
                E::from_parse_error(input.state.cx_mut().best_after_cut(p))
            } else {
                e
            };
            if books {
                cut_end(input, depth);
            }
            e
        }
        Err(e) => return Err(e),
    };
    input.reset(&cp);
    resynchronize(skip, sync, input, e)
}

/// The skip to the synchronization point and the point itself, after the body
/// failed with `e`, which is what went wrong where there is no such point -
/// not the end of the input the skip ran into.
#[inline(always)]
fn resynchronize<'a, B: Slice, Cx, O, Skipped, Synced, K, Y, E>(
    skip: &mut K,
    sync: &mut Y,
    input: &mut InputOf<B, Cx>,
    e: E,
) -> Result<Option<O>, ErrMode<E>>
where
    Cx: crate::Ctx,
    K: Parser<InputOf<B, Cx>, Skipped, ErrMode<E>>,
    Y: Parser<InputOf<B, Cx>, Synced, ErrMode<E>>,
    E: RtError<'a, Cx, B>,
{
    if !E::RECORDING {
        // One error is as good as another.
        skip.parse_next(input)?;
        sync.parse_next(input)?;
        input.state.cx_mut().record_recovery(None);
        return Ok(None);
    }
    match skip.parse_next(input).map(|_| ()) {
        Ok(()) => {}
        Err(ErrMode::Backtrack(_)) => return Err(ErrMode::Backtrack(e)),
        Err(e) => return Err(e),
    }
    match sync.parse_next(input).map(|_| ()) {
        Ok(()) => {}
        Err(ErrMode::Backtrack(_)) => return Err(ErrMode::Backtrack(e)),
        Err(e) => return Err(e),
    }
    input.state.cx_mut().record_recovery(e.into_parse_error());
    Ok(None)
}

/// `intern(p)` - run `p` and intern what it yields, in the interner the
/// context carries (ADR 14). The whole of `Symbol`'s value is that a parse
/// which sees the same text twice returns the same 4-byte id twice, so the
/// consumer compares ids instead of strings.
///
/// `ident` is `intern(raw_ident)`, and that is the whole of its definition:
/// this combinator is the general form of a thing the `ident` builtin used
/// to do in one hard-coded place (ADR 18).
///
/// The output only has to be `AsRef<str>`, so `intern(string)`,
/// `intern(until(";"))` and `intern(alpha1)` all work; interning something
/// that is not text is a type error at the call site.
///
/// Two properties the caller inherits, both from the interner and neither
/// from here: a symbol means nothing against a *different* interner (see
/// `rt::fold_pieces`, which builds one context per piece), and an
/// alternative that interns and then backtracks leaves its entry behind -
/// no symbol is ever wrong, the interner just holds more than the result
/// names.
pub fn intern<'a, Cx: crate::Ctx, O: AsRef<str>, P, E>(
    mut p: P,
) -> impl FnMut(&mut ParseInputOf<'a, Cx>) -> Result<crate::Symbol, ErrMode<E>>
where
    P: Parser<ParseInputOf<'a, Cx>, O, ErrMode<E>>,
{
    move |input| {
        let text = p.parse_next(input)?;
        Ok(input.state.cx_mut().intern(text.as_ref()))
    }
}

/// `digit1`, `alpha1`, `multispace0`, ... - a run of a fixed ASCII class,
/// scanned eight bytes at a time instead of one character at a time (see
/// [`crate::ascii`]).
///
/// `min` is `0` or `1`: the difference between `digit0` and `digit1`, and the
/// only reason this can fail.
pub fn class<'a, Cx: crate::Ctx, E: RtError<'a, Cx>>(
    class: AsciiClass,
    min: usize,
) -> impl FnMut(&mut ParseInputOf<'a, Cx>) -> Result<&'a str, ErrMode<E>> {
    // Always inlined: the whitespace skip of both copies of a stream
    // grammar (ADR 27 §3, *Per-mode copies*) shares this closure, and with
    // two callers the compiler would call it at every skip instead.
    #[inline(always)]
    move |input| {
        let n = class.run(input.as_bstr());
        if n < min {
            return Err(ErrMode::Backtrack(E::from_input(input)));
        }
        Ok(input.next_slice(n))
    }
}

/// `(not(digit) any)*` and the like - a run of everything *but* a fixed
/// ASCII class, scanned eight bytes at a time ([`AsciiClass::run_not`]).
/// The character loop whose only terminator is a class built-in becomes this.
///
/// `min` is `0` or `1`, as in [`class`]. The run stops before an ASCII byte
/// or at the end, both character boundaries, so the cut is unchecked.
pub fn class_not<'a, Cx: crate::Ctx, E: RtError<'a, Cx>>(
    class: AsciiClass,
    min: usize,
) -> impl FnMut(&mut ParseInputOf<'a, Cx>) -> Result<&'a str, ErrMode<E>> {
    move |input| {
        let n = class.run_not(input.as_bstr());
        if n < min {
            return Err(ErrMode::Backtrack(E::from_input(input)));
        }
        // SAFETY: `n` stops before an ASCII byte or at the end of the input,
        // see `AsciiClass::run_not`.
        Ok(unsafe { take_on_boundary(input, n) })
    }
}

/// The digits of a decimal integer at the start of `b`: `0` alone, or `1`-`9`
/// and the digits after it - what winnow's `dec_uint` takes. 0 when there is
/// none.
#[inline(always)]
fn dec_digits(b: &[u8]) -> usize {
    match b.first() {
        Some(b'0') => 1,
        Some(b'1'..=b'9') => 1 + b[1..].iter().take_while(|c| c.is_ascii_digit()).count(),
        _ => 0,
    }
}

/// The first `len` bytes, a sign and digits [`dec_digits`] found, read as a
/// `T` and consumed. A value that does not fit is an error at the start of the
/// number, with the reason, and consumes nothing.
#[inline(always)]
fn dec_value<'a, B: Slice, Cx: crate::Ctx, T, E: RtError<'a, Cx, B>>(
    input: &mut InputOf<B, Cx>,
    len: usize,
) -> Result<T, ErrMode<E>>
where
    T: std::str::FromStr,
    T::Err: std::fmt::Display,
{
    // SAFETY: the bytes are an ASCII sign and ASCII digits, which are UTF-8.
    let text = unsafe { std::str::from_utf8_unchecked(&input.as_bstr()[..len]) };
    match text.parse::<T>() {
        Ok(v) => {
            // SAFETY: `len` bytes were just read, so they are in bounds, and
            // they are ASCII: the cut after them is a character boundary.
            unsafe { input.next_slice_unchecked(len) };
            Ok(v)
        }
        Err(e) => Err(ErrMode::Backtrack(E::external(input, e))),
    }
}

/// `u8` … `usize` - an unsigned decimal integer.
///
/// Was winnow's `dec_uint`, which takes the same text and then, since winnow
/// 1.0, checks as UTF-8 what it matched as ASCII digits: on the 1BRC shape
/// (`benches/interning.rs`, `parse/rows`) that made a parse 30 % slower. Here
/// the digits are read as text without the check, and a value too large for
/// `T` says so (`number too large to fit in target type`) where winnow's
/// reported only the position. What is accepted, what is consumed and where
/// a failure is are winnow's (`tests/dec_builtin_test.rs`).
#[inline]
pub fn dec_uint<'a, B: Slice, Cx: crate::Ctx, T, E: RtError<'a, Cx, B>>(
    input: &mut InputOf<B, Cx>,
) -> Result<T, ErrMode<E>>
where
    T: std::str::FromStr,
    T::Err: std::fmt::Display,
{
    match dec_digits(input.as_bstr()) {
        0 => Err(ErrMode::Backtrack(E::from_input(input))),
        n => dec_value(input, n),
    }
}

/// `i8` … `isize` - a signed decimal integer: `0`, or `1`-`9` and the digits
/// after it with an optional `+` or `-` before - winnow's `dec_int`, which
/// takes a sign only before a digit that is not `0`, so `-0` and `+05` are no
/// number.
#[inline]
pub fn dec_int<'a, B: Slice, Cx: crate::Ctx, T, E: RtError<'a, Cx, B>>(
    input: &mut InputOf<B, Cx>,
) -> Result<T, ErrMode<E>>
where
    T: std::str::FromStr,
    T::Err: std::fmt::Display,
{
    let b = input.as_bstr();
    match b.first() {
        Some(b'+' | b'-') => match dec_digits(&b[1..]) {
            n if n > 0 && b[1] != b'0' => dec_value(input, 1 + n),
            _ => {
                // As winnow's: the failure is where the digit after the sign
                // is missing, and nothing is consumed.
                let cp = input.checkpoint();
                // SAFETY: the sign is one ASCII byte, so in bounds and
                // followed by a character boundary.
                unsafe { input.next_slice_unchecked(1) };
                let e = E::from_input(input);
                input.reset(&cp);
                Err(ErrMode::Backtrack(e))
            }
        },
        _ => dec_uint(input),
    }
}

/// `if(cond)` (ADR 26 D4): nothing consumed, and a backtrack where `cond`
/// does not hold, expecting `what` - the message, or the condition as
/// written.
#[inline]
pub fn guard<'a, B: Slice, Cx: crate::Ctx, E: RtError<'a, Cx, B>>(
    input: &mut InputOf<B, Cx>,
    holds: bool,
    what: &'static str,
) -> Result<(), ErrMode<E>> {
    if holds {
        Ok(())
    } else {
        let at = input.current_token_start();
        Err(ErrMode::Backtrack(E::from_input(input).expected(at, what)))
    }
}

/// An integer that a computed repetition bound may be (ADR 26 D3).
pub trait Bound: Copy {
    /// The value, saturated into `i128`.
    fn wide(self) -> i128;
}

macro_rules! bound_from {
    ($($t:ty),*) => {$(
        impl Bound for $t {
            #[inline(always)]
            fn wide(self) -> i128 {
                i128::try_from(self).unwrap_or(i128::MAX)
            }
        }
    )*};
}
bound_from!(u8, u16, u32, u64, u128, usize, i8, i16, i32, i64, i128, isize);

/// Computed bounds as the repetition takes them: `k` elements with
/// `min <= k <= max`, a bound below zero below every `k`. `None` when no
/// `k` is possible - `{0, n - 1}` with `n = 0` - and the repetition fails
/// where it stands.
#[inline]
pub fn bounds<A: Bound, B: Bound>(min: A, max: Option<B>) -> Option<(usize, Option<usize>)> {
    let lo = min.wide().max(0);
    let lo = usize::try_from(lo).ok()?;
    match max {
        None => Some((lo, None)),
        Some(hi) => {
            let hi = hi.wide();
            if hi < lo as i128 {
                return None;
            }
            Some((lo, Some(usize::try_from(hi).unwrap_or(usize::MAX))))
        }
    }
}

/// `digit` - one ASCII digit, as the `char` it is.
///
/// Was winnow's `one_of('0'..='9')`, which decodes a UTF-8 character and then
/// tests the range. A digit is one byte, so the byte is tested first and
/// nothing is decoded unless it passes. Callgrind, per parse: `digit` 79 → 66
/// instructions, `digit{1,2}` 96 → 67, the 1BRC temperature 209 → 157, and a
/// run of `digit*` 15 → 9 per character; branches fall with them and
/// mispredicts do not move.
///
/// The consuming half is an unchecked cut of one byte, not `next_slice(1)`: on
/// a `&str` the latter checks that the cut lands on a character boundary, and
/// that check made the long run *slower* than `one_of` (20 per character)
/// while the short cases still won. After an ASCII digit it always does.
pub fn digit<'a, Cx: crate::Ctx, E: RtError<'a, Cx>>(
) -> impl FnMut(&mut ParseInputOf<'a, Cx>) -> Result<char, ErrMode<E>> {
    move |input| match input.as_bstr().first() {
        Some(&b) if b.is_ascii_digit() => {
            // SAFETY: the first byte is an ASCII digit: offset 1 is just
            // after an ASCII byte, a character boundary.
            unsafe { take_on_boundary(input, 1) };
            Ok(b as char)
        }
        _ => Err(ErrMode::Backtrack(E::from_input(input))),
    }
}

/// `hex_digit` - one ASCII hex digit (`0`-`9`, `a`-`f`, `A`-`F`), as the
/// `char` it is: [`digit`] for base 16, the same byte test and unchecked cut.
pub fn hex_digit<'a, Cx: crate::Ctx, E: RtError<'a, Cx>>(
) -> impl FnMut(&mut ParseInputOf<'a, Cx>) -> Result<char, ErrMode<E>> {
    move |input| match input.as_bstr().first() {
        Some(&b) if b.is_ascii_hexdigit() => {
            // SAFETY: the first byte is ASCII: offset 1 is a character
            // boundary.
            unsafe { take_on_boundary(input, 1) };
            Ok(b as char)
        }
        _ => Err(ErrMode::Backtrack(E::from_input(input))),
    }
}

/// `raw_ident` - [`class`] for the ASCII stretch, `wide` for a character that
/// is not ASCII.
///
/// An identifier is Unicode alphanumeric, so an umlaut belongs to the one it
/// stands in and the ASCII class alone would stop there. Deferred decoding is
/// exactly this split: the scan runs on bytes and a `char` is built only where
/// a byte with its high bit set says one is needed.
pub fn class_or_wide<'a, Cx: crate::Ctx, E: RtError<'a, Cx>>(
    class: AsciiClass,
    wide: fn(char) -> bool,
    min: usize,
) -> impl FnMut(&mut ParseInputOf<'a, Cx>) -> Result<&'a str, ErrMode<E>> {
    move |input| {
        let rest = input.peek_slice(input.eof_offset());
        let n = class.run_or_wide(rest, wide);
        if n < min {
            return Err(ErrMode::Backtrack(E::from_input(input)));
        }
        Ok(input.next_slice(n))
    }
}

/// A [`ParseContext::trivia_memo`](crate::ParseContext::trivia_memo) that
/// remembers no skip.
#[doc(hidden)]
pub const TRIVIA_UNSEEN: (usize, usize, usize) = (0, usize::MAX, usize::MAX);

/// [`skip_trivia`] after a cut `=>`: the trivia there belongs to what the
/// cut committed to, so a skip that fails is a cut failure, not a backtrack.
/// A grammar whose `WS` can fail - `WS -> () = " "* not("~")` - otherwise
/// left a committed sequence through it, and an alternative after it was
/// tried. Only the code generator calls this.
#[doc(hidden)]
#[inline]
pub fn skip_trivia_cut<'a, B: Slice, Cx, E, F>(
    ws: F,
    input: &mut InputOf<B, Cx>,
) -> Result<(), ErrMode<E>>
where
    Cx: crate::Ctx,
    E: RtError<'a, Cx, B>,
    F: FnMut(&mut InputOf<B, Cx>) -> Result<(), ErrMode<E>>,
{
    match skip_trivia(ws, input) {
        Err(ErrMode::Backtrack(e)) => {
            input.state.cx_mut().cut_by = CutBy::Arrow;
            Err(ErrMode::Cut(e))
        }
        r => r,
    }
}

/// The implicit whitespace skip between the tokens of a syntactic rule.
///
/// Only the code generator calls this, and that is the point: what the skip
/// records is marked trivia, so a message can rank it below the token the
/// grammar was actually looking for. A `WS` that a grammar calls itself goes
/// through the ordinary path and is an ordinary rule.
#[inline(always)]
pub fn skip_trivia<'a, B: Slice, Cx, E, F>(
    mut ws: F,
    input: &mut InputOf<B, Cx>,
) -> Result<(), ErrMode<E>>
where
    Cx: crate::Ctx,
    E: RtError<'a, Cx, B>,
    F: FnMut(&mut InputOf<B, Cx>) -> Result<(), ErrMode<E>>,
{
    // The memo keys on the address of what is left rather than on the
    // offset: both name the position, but the address needs no subtraction
    // from where the input began, so a loop of skips keeps one value less
    // alive - in a fold over a large sequence, that is a register.
    let from = (**input).as_bstr().as_ptr() as usize;
    // **A skip already made is not made again** - see
    // `ParseContext::trivia_memo`. Where the last one ended there is nothing
    // left to skip, and where it began it ends where it ended. Only the same
    // skip, though: an inherited rule skips with its own grammar's `WS`, and
    // this instance's address is what tells them apart. Two instances that
    // a linker folded into one are the same code and skip the same.
    let this = skip_trivia::<B, Cx, E, F> as fn(F, &mut InputOf<B, Cx>) -> _ as usize;
    let (memo_skip, memo_from, memo_to) = input.state.cx_mut().trivia_memo;
    let r = if memo_skip == this && from == memo_to {
        Ok(())
    } else if memo_skip == this && from == memo_from {
        input.next_slice(memo_to - memo_from);
        Ok(())
    } else {
        let outer = input.state.cx_mut().in_trivia;
        input.state.cx_mut().in_trivia = true;
        let r = ws(input);
        input.state.cx_mut().in_trivia = outer;
        if r.is_ok() {
            let to = (**input).as_bstr().as_ptr() as usize;
            input.state.cx_mut().trivia_memo = (this, from, to);
        }
        r
    };
    // Where this skip ran, for `ParseContext::record`: an attempt that failed
    // inside the trivia its own rule skipped has not begun. Skips *chain* -
    // a rule skips at its start and the first element of its sequence skips
    // again at the same position - so one that begins where the last one
    // ended continues it rather than replacing it. A skip that begins
    // anywhere else starts a new chain, which is exactly the case where a
    // token was consumed in between. Only the diagnosing pass records
    // anything, so only it pays the two stores.
    if E::RECORDING {
        let to = input.current_token_start();
        // The chain is kept in offsets: back from the address to one.
        let from = to - (((**input).as_bstr().as_ptr() as usize) - from);
        let chain = &mut input.state.cx_mut().last_trivia;
        if chain.1 == from {
            chain.1 = to;
        } else {
            *chain = (from, to);
        }
    }
    r
}

/// Gives a builtin an expectation (`identifier`, `integer literal`) if it
/// failed without one - winnow's own primitives only report the position.
pub fn expected<'a, B: Slice, Cx: crate::Ctx, O, P, E: RtError<'a, Cx, B>>(
    what: &'static str,
    mut p: P,
) -> impl FnMut(&mut InputOf<B, Cx>) -> Result<O, ErrMode<E>>
where
    P: Parser<InputOf<B, Cx>, O, ErrMode<E>>,
{
    move |input| {
        let start = input.current_token_start();
        match p.parse_next(input) {
            Err(ErrMode::Backtrack(e)) => Err(ErrMode::Backtrack(e.expected(start, what))),
            r => r,
        }
    }
}

/// `fail("…")`: verbatim message, high priority - but not fatal. An error
/// that got further still wins (progress before priority).
pub fn fail<'a, B: Slice, Cx: crate::Ctx, O, E: RtError<'a, Cx, B>>(
    message: &'static str,
) -> impl FnMut(&mut InputOf<B, Cx>) -> Result<O, ErrMode<E>> {
    move |input| Err(ErrMode::Backtrack(E::fail(input, message)))
}

/// Finishes a call of the public `parse_<rule>()`.
///
/// The returned error is not necessarily the most informative one - one that
/// got further may have been hidden along the way by a successful backtrack.
/// And if the rule succeeded without consuming everything, the recorded
/// reason is the answer - otherwise only "expected end of input" would remain.
pub fn finish<B: Slice, Cx: crate::Ctx, O>(
    input: &mut InputOf<B, Cx>,
    result: Result<O, ErrMode<ParseError>>,
) -> Result<O, ParseError> {
    match result {
        Ok(v) => {
            if input.eof_offset() == 0 {
                Ok(v)
            } else {
                let e = ParseError::from_stream(input).add_expected("end of input");
                Err(input.state.cx_mut().best(e))
            }
        }
        Err(ErrMode::Backtrack(e)) => Err(input.state.cx_mut().best(e)),
        Err(ErrMode::Cut(e)) => Err(input.state.cx_mut().best_after_cut(e)),
        Err(ErrMode::Incomplete(_)) => {
            Err(ParseError::from_stream(input).with_message("incomplete input"))
        }
    }
}

/// The fast pass of an entry point: `Some` only when it accepted the whole
/// input. Otherwise the input is back where it started - the diagnosing pass
/// may run - and the state is as the fast pass left it, `fold` included.
pub fn accepted<B: Slice, Cx, O, F>(input: &mut InputOf<B, Cx>, fast: F) -> Option<O>
where
    Cx: crate::Ctx,
    F: FnOnce(&mut InputOf<B, Cx>) -> Result<O, ErrMode<EmptyError>>,
{
    let cp = input.checkpoint();
    match fast(input) {
        Ok(v) if input.eof_offset() == 0 => Some(v),
        _ => {
            input.reset(&cp);
            None
        }
    }
}

/// Runs a call of the public `parse_<rule>()` - ADR 17.
///
/// `fast` and `diagnose` are the rule's parser instantiated with `EmptyError`
/// and with [`ParseError`]; what happens between them is
/// [`Diagnose`]'s to say. A parse that succeeds costs the
/// fast pass alone. One that fails - or leaves input over, whose reason only
/// the diagnosing pass can name - is parsed again with the full engine, and
/// that error goes out through [`finish`].
pub fn entry<B: Slice, Cx, O, F, D>(
    input: &mut InputOf<B, Cx>,
    fast: F,
    diagnose: D,
) -> Result<O, ParseError>
where
    Cx: crate::Ctx,
    F: FnOnce(&mut InputOf<B, Cx>) -> Result<O, ErrMode<EmptyError>>,
    D: FnOnce(&mut InputOf<B, Cx>) -> Result<O, ErrMode<ParseError>>,
{
    input.state.cx_mut().begin_parse();
    match input.state.cx_mut().diagnose {
        Diagnose::Eager => {}
        Diagnose::Off => return accepted(input, fast).ok_or_else(ParseError::undiagnosed),
        Diagnose::ReplayInPlace => {
            if let Some(v) = accepted(input, fast) {
                return Ok(v);
            }
        }
        Diagnose::Replay => {
            let snapshot = input.state.cx_mut().user_state.clone();
            if let Some(v) = accepted(input, fast) {
                return Ok(v);
            }
            input.state.cx_mut().user_state = snapshot;
        }
    }
    diagnose_from_here(input, diagnose)
}

/// [`entry`] for a `par_fold` rule: the replay starts at the item the fast
/// pass stopped in, not at the beginning of the input.
///
/// The fold in the rule's body ([`par_fold_recording`]) leaves behind where it
/// stopped and how many items it had accepted. Those items are independent of
/// one another and of any state - that is what `par_fold` promises (ADR 24 §2),
/// and what lets pieces of the input be parsed on separate cores - so a
/// diagnosing pass that skips them sees exactly what a pass over everything
/// would see at that point: the same item, the same error, at the same
/// offset, numbered the same. What it does not see are the errors recorded
/// inside the accepted items, and those lie before this one and would lose
/// on progress anyway. The cost of a failure is one item in diagnose mode.
///
/// Should the tail parse after all - an item that did depend on what came
/// before it, which no checked `par_fold` has - the whole input is diagnosed
/// instead, as [`entry`] would.
pub fn entry_framed<B: Slice, Cx, O, F, D>(
    input: &mut InputOf<B, Cx>,
    fast: F,
    diagnose: D,
) -> Result<O, ParseError>
where
    Cx: crate::Ctx,
    F: FnOnce(&mut InputOf<B, Cx>) -> Result<O, ErrMode<EmptyError>>,
    D: Fn(&mut InputOf<B, Cx>) -> Result<O, ErrMode<ParseError>>,
{
    input.state.cx_mut().begin_parse();
    let origin = input.current_token_start();
    let base = input.state.cx_mut().fold.base;
    match input.state.cx_mut().diagnose {
        Diagnose::Eager => return diagnose_from_here(input, diagnose),
        Diagnose::Off => return accepted(input, fast).ok_or_else(ParseError::undiagnosed),
        Diagnose::ReplayInPlace => {
            if let Some(v) = accepted(input, fast) {
                return Ok(v);
            }
        }
        Diagnose::Replay => {
            let snapshot = input.state.cx_mut().user_state.clone();
            if let Some(v) = accepted(input, fast) {
                return Ok(v);
            }
            input.state.cx_mut().user_state = snapshot;
        }
    }
    let cp = input.checkpoint();
    let FoldProgress { seen, at, .. } = input.state.cx_mut().fold;
    // Skip the items the fast pass accepted. `at` is absolute (a stream
    // position), `origin` is where this call began.
    let skip = at.saturating_sub(origin).min(input.eof_offset());
    input.next_slice(skip);
    input.state.cx_mut().fold = FoldProgress {
        base: base + seen,
        seen: 0,
        at,
    };
    match diagnose_from_here(input, &diagnose) {
        Err(e) => Err(e),
        Ok(_) => {
            input.reset(&cp);
            input.state.cx_mut().fold = FoldProgress {
                base,
                seen: 0,
                at: origin,
            };
            diagnose_from_here(input, diagnose)
        }
    }
}

/// The diagnosing pass from the current position: the recorded error
/// belongs to this run, and [`finish`] selects between it and the returned one.
fn diagnose_from_here<B: Slice, Cx, O, D>(
    input: &mut InputOf<B, Cx>,
    diagnose: D,
) -> Result<O, ParseError>
where
    Cx: crate::Ctx,
    D: FnOnce(&mut InputOf<B, Cx>) -> Result<O, ErrMode<ParseError>>,
{
    input.state.cx_mut().furthest = None;
    input.state.cx_mut().cut_stash.clear();
    // The fast pass's skips ran the grammar's trivia actions against a user
    // state that `Diagnose::Replay` has since put back: this pass runs them
    // again rather than taking their ends on trust.
    input.state.cx_mut().trivia_memo = TRIVIA_UNSEEN;
    let result = diagnose(input);
    finish(input, result)
}
