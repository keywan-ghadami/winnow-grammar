//! **A limit on how deep a parse nests** (Nikaia #4794): what the
//! `parse_<rule>_…_depth` entries of a `#[depth]` rule count with.
//!
//! A rule that reaches itself is one level each time it is entered, whichever
//! rule of its cycle it is, and gives the level back when it is left - with a
//! match, a failure or a backtrack. The level past the limit fails the parse
//! as a cut: no alternative, repetition, lookahead or `recover(…)` goes on
//! past it, for a text that nests too deep is not to be read as another one.
//!
//! **A rule that was only tried is not a level.** The level past the limit is
//! one when it matches, or when it has read something and goes a level deeper;
//! where it fails before that, the text does not nest there. The fast pass
//! passes over an alternative by its first byte and the diagnosing pass tries
//! it, so an error at the mere attempt would depend on the
//! [`Diagnose`](crate::Diagnose) mode. How far the parse goes is bounded all
//! the same: without reading, only the rules of a cycle follow each other.
//!
//! The count runs only where the error type says so
//! ([`Diagnostics::COUNTS`]), so a parse without a limit has nothing of it.

use super::{InputOf, RtError, Slice};
use crate::Diagnostics;
use winnow::error::ErrMode;
use winnow::stream::{Location, Stream};

/// The levels of a parse with a limit, in
/// [`StepDrops`](crate::StepDrops): a box the context has only where a parse
/// needs one, so that no other parse moves more than it did.
#[derive(Debug, Clone, Copy, Default)]
pub struct Levels {
    limit: usize,
    now: usize,
    /// Where the level past the limit begins, while `now` is past it.
    over: usize,
    passed: bool,
}

/// Before a parse, or a piece of one: no level is open, and `limit` may be.
#[doc(hidden)]
pub fn limit<S>(ctx: &mut crate::ParseContext<S>, limit: usize) {
    ctx.drops.get_or_insert_with(Box::default).depth = Levels {
        limit,
        ..Levels::default()
    };
}

/// Before a pass, or a step of a stream, is parsed, or parsed again: what an
/// earlier attempt went past is not this one's.
#[doc(hidden)]
#[inline]
pub fn restart<B: Slice, Cx: crate::Ctx>(input: &mut InputOf<B, Cx>) {
    let levels = levels(input);
    levels.now = 0;
    levels.passed = false;
}

#[inline(always)]
fn levels<B: Slice, Cx: crate::Ctx>(input: &mut InputOf<B, Cx>) -> &mut Levels {
    let cx = input.state.cx_mut();
    &mut cx.drops.get_or_insert_with(Box::default).depth
}

/// A rule that reaches itself begins; `trivia` is the skip before its first
/// token.
#[doc(hidden)]
#[inline]
pub fn enter<'a, B: Slice, Cx: crate::Ctx, E: RtError<'a, Cx, B>>(
    input: &mut InputOf<B, Cx>,
    trivia: impl FnOnce(&mut InputOf<B, Cx>),
) -> Result<(), ErrMode<E>> {
    let levels = levels(input);
    if levels.now < levels.limit {
        levels.now += 1;
        return Ok(());
    }
    enter_past(input, trivia)
}

#[cold]
#[inline(never)]
fn enter_past<'a, B: Slice, Cx: crate::Ctx, E: RtError<'a, Cx, B>>(
    input: &mut InputOf<B, Cx>,
    trivia: impl FnOnce(&mut InputOf<B, Cx>),
) -> Result<(), ErrMode<E>> {
    let start = input.checkpoint();
    trivia(input);
    let at = input.current_token_start();
    input.reset(&start);
    let levels = levels(input);
    if levels.now == levels.limit {
        levels.over = at;
    } else if levels.over != at {
        // The rules between that level and here are still under way and began
        // past it: the input goes back to it only when it is left (`leave`),
        // for a parser never ends before where it began.
        let error = too_deep(input);
        input.reset(&start);
        return Err(error);
    }
    levels.now += 1;
    Ok(())
}

/// The rule [`enter`] let in is left, with `result`.
#[doc(hidden)]
#[inline]
pub fn leave<'a, B: Slice, Cx: crate::Ctx, O, E: RtError<'a, Cx, B>>(
    input: &mut InputOf<B, Cx>,
    result: Result<O, ErrMode<E>>,
) -> Result<O, ErrMode<E>> {
    let levels = levels(input);
    levels.now -= 1;
    if levels.now == levels.limit {
        return leave_past(input, result);
    }
    result
}

/// The level past the limit is left: too deep where it matched, or where a
/// level further in was.
#[cold]
#[inline(never)]
fn leave_past<'a, B: Slice, Cx: crate::Ctx, O, E: RtError<'a, Cx, B>>(
    input: &mut InputOf<B, Cx>,
    result: Result<O, ErrMode<E>>,
) -> Result<O, ErrMode<E>> {
    if result.is_ok() {
        return Err(too_deep(input));
    }
    if levels(input).passed {
        to_level_past(input);
    }
    result
}

/// Puts the input where the level past the limit begins.
fn to_level_past<B: Slice, Cx: crate::Ctx>(input: &mut InputOf<B, Cx>) {
    let over = levels(input).over;
    input.input.reset_to_start();
    let _ = input.input.next_slice(over);
}

/// The error of the level past the limit, where it begins.
#[cold]
#[inline(never)]
fn too_deep<'a, B: Slice, Cx: crate::Ctx, E: RtError<'a, Cx, B>>(
    input: &mut InputOf<B, Cx>,
) -> ErrMode<E> {
    let levels = levels(input);
    levels.passed = true;
    let limit = levels.limit;
    to_level_past(input);
    ErrMode::Cut(E::refusal(
        input,
        format_args!("nested more than {limit} levels deep, the limit that `depth: {limit}` sets"),
    ))
}

/// Whether the failure under way is that of a level past the limit, which no
/// `recover(…)` skips over.
#[inline(always)]
pub(super) fn passed<B: Slice, Cx: crate::Ctx, E: Diagnostics>(input: &InputOf<B, Cx>) -> bool {
    let drops = &input.state.cx().drops;
    E::COUNTS && drops.as_ref().is_some_and(|d| d.depth.passed)
}
