//! A `par_fold` rule's input read from a [`Read`] - stage 0 of ADR 27.
//!
//! A block is read, cut just past the last frame boundary in it, and what lies
//! before the cut is parsed with the rule's own pieces driver; the rest waits
//! for the next block. A block starts and ends just past a boundary, so it is
//! a piece in the sense of ADR 24 §1, and the merged result is the sequential
//! parse's. Nothing about the generated parser changes: it never sees a
//! buffer edge.

use crate::error::{Diagnostics, ParseError};
use std::io::Read;
use std::sync::Arc;
use winnow::stream::{LocatingSlice, Stream};

/// A read buffer: `data[..filled]` is what has been read. The rest of
/// `data` is zeroed once, when it grows, so that a read of a few bytes does
/// not clear a block's worth first.
///
/// **The buffer is counted, and one of a pool** (Nikaia's
/// ADR-stream-buffers-v1 D1, D8): `data` is behind an [`Arc`], so that a
/// [`BufView`] of it keeps it where it is after the stream has moved on.
/// While nothing but the stream counts it, it is read into and moved within
/// as before. Where a view holds it, nothing in it may change: what the
/// stream still needs of it moves to the start of a free buffer of the pool,
/// and the held one goes back to the pool, to be read into again once its
/// last view is gone. The pool holds at most `pool` buffers, the current one
/// among them; they are allocated as they are first needed, and each grows
/// only as far as the stream's bound on memory lets it (`Reading`).
///
/// It also keeps count of the lines it has dropped, so that an error can say
/// where it is when its input is gone ([`Buf::excerpt`]).
pub(crate) struct Buf {
    data: Arc<Vec<u8>>,
    filled: usize,
    /// The pool's other buffers: each free where nothing but this list
    /// counts it.
    spare: Vec<Arc<Vec<u8>>>,
    /// How many buffers the pool may hold, `data` with them.
    pool: usize,
    /// Bytes dropped so far: the stream's offset of `data[0]`.
    pub(crate) dropped: usize,
    /// `\n` among them.
    lines: usize,
    /// The stream's offset where the line `data[0]` is on begins.
    line_start: usize,
    /// The last read returned less than it was asked: the end may be next.
    short: bool,
}

impl Default for Buf {
    fn default() -> Self {
        Buf::with_pool(Reading::default().buffers)
    }
}

/// Every buffer of the pool is held by a view: the stream has nowhere to move
/// what it still needs ([`Buf::drop_front`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PoolFull(pub(crate) usize);

/// **A view of a stream's buffer that keeps it**: a count on the buffer and
/// where in it the bytes lie. The buffer is not read into again, nor handed
/// out by the pool, while a view of it is alive (Nikaia's
/// ADR-stream-buffers-v1 D5, reuse).
#[derive(Clone)]
pub struct BufView {
    buf: Arc<Vec<u8>>,
    start: usize,
    end: usize,
}

impl BufView {
    /// The bytes it views.
    pub fn bytes(&self) -> &[u8] {
        &self.buf[self.start..self.end]
    }

    /// Whether `self` and `other` view the same buffer.
    pub fn same_buffer(&self, other: &BufView) -> bool {
        Arc::ptr_eq(&self.buf, &other.buf)
    }
}

impl std::fmt::Debug for BufView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "BufView({:?})", String::from_utf8_lossy(self.bytes()))
    }
}

impl Buf {
    /// An empty buffer of a pool of `pool` buffers (at least two: the one
    /// read into, and the one what is left of it moves to).
    pub(crate) fn with_pool(pool: usize) -> Self {
        Buf {
            data: Arc::new(Vec::new()),
            filled: 0,
            spare: Vec::new(),
            pool: pool.max(2),
            dropped: 0,
            lines: 0,
            line_start: 0,
            short: false,
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.filled
    }

    pub(crate) fn bytes(&self) -> &[u8] {
        &self.data[..self.filled]
    }

    /// A view of `bytes()[range]` that keeps this buffer as it is.
    // Handed out by the emit sink (Nikaia #2852, item 2); tested here.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn view(&self, range: std::ops::Range<usize>) -> BufView {
        assert!(range.start <= range.end && range.end <= self.filled);
        BufView {
            buf: Arc::clone(&self.data),
            start: range.start,
            end: range.end,
        }
    }

    /// Whether a view holds the buffer: then nothing in it may change.
    pub(crate) fn held(&self) -> bool {
        Arc::strong_count(&self.data) > 1
    }

    /// One read of up to `n` bytes, appended; `Ok(0)` is the end.
    ///
    /// After a read that returned less than it was asked, the next one does
    /// not grow the buffer while it has room: it is most likely the one that
    /// finds the end, and growing for it cost a short input a `realloc`
    /// (`stream_profile list`). Otherwise a read gets room for all of `n`.
    ///
    /// The buffer is not held: [`Buf::drop_front`] moved what was in a held
    /// one to a free one.
    pub(crate) fn read_from(&mut self, reader: &mut impl Read, n: usize) -> std::io::Result<usize> {
        let n = n.max(1);
        let filled = self.filled;
        let short = self.short;
        let data = Arc::get_mut(&mut self.data).expect("a held buffer is moved from before a read");
        let free = data.len() - filled;
        if free < n && !(short && free > 0) {
            let need = filled + n;
            data.resize(need.max(data.len() * 2), 0);
        }
        let end = (filled + n).min(data.len());
        let got = reader.read(&mut data[filled..end])?;
        self.short = got < end - filled;
        self.filled += got;
        Ok(got)
    }

    /// How much of the first `k` bytes may go while the line the `k`-th is
    /// on stays, for an error's excerpt: all of them, unless that line began
    /// within `limit` bytes before - a line longer than that is cut, so the
    /// bound on memory holds for one long line too.
    pub(crate) fn droppable(&self, k: usize, limit: usize) -> usize {
        match memchr::memrchr(b'\n', &self.data[..k]) {
            Some(i) if k - (i + 1) <= limit => i + 1,
            Some(_) => k,
            None if self.line_start == self.dropped && k <= limit => 0,
            None => k,
        }
    }

    /// Drops the first `k` bytes. Where a view holds the buffer, the rest
    /// moves to the start of a free buffer of the pool instead (Nikaia's
    /// ADR-stream-buffers-v1 D8) - `k` may then be 0 - and the held one waits
    /// in the pool for its last view to go.
    pub(crate) fn drop_front(&mut self, k: usize) -> Result<(), PoolFull> {
        let next = if self.held() {
            Some(self.free_buffer()?)
        } else {
            None
        };
        let gone = &self.data[..k];
        self.lines += count_lines(gone);
        if let Some(i) = memchr::memrchr(b'\n', gone) {
            self.line_start = self.dropped + i + 1;
        }
        self.dropped += k;
        match next {
            Some(mut next) => {
                let rest = &self.data[k..self.filled];
                let into = Arc::get_mut(&mut next).expect("a free buffer is held by nothing");
                if into.len() < rest.len() {
                    into.resize(rest.len(), 0);
                }
                into[..rest.len()].copy_from_slice(rest);
                let held = std::mem::replace(&mut self.data, next);
                self.spare.push(held);
            }
            None => {
                let filled = self.filled;
                Arc::get_mut(&mut self.data)
                    .expect("a buffer no view holds")
                    .copy_within(k..filled, 0);
            }
        }
        self.filled -= k;
        Ok(())
    }

    /// A buffer of the pool no view holds, taken out of the pool's list: one
    /// read before where there is one - the last given back first, so that
    /// a loop that holds one buffer at a time keeps reusing it - a new one
    /// where the pool has room. Every one held: [`PoolFull`].
    fn free_buffer(&mut self) -> Result<Arc<Vec<u8>>, PoolFull> {
        if let Some(i) = self.spare.iter().rposition(|b| Arc::strong_count(b) == 1) {
            return Ok(self.spare.swap_remove(i));
        }
        if self.spare.len() + 1 < self.pool {
            return Ok(Arc::new(Vec::new()));
        }
        Err(PoolFull(self.pool))
    }

    /// The line the stream position `offset` is on, if the buffer still
    /// holds it.
    pub(crate) fn excerpt(&self, offset: usize) -> Option<crate::error::Excerpt> {
        Lines {
            bytes: self.bytes(),
            dropped: self.dropped,
            lines: self.lines,
            line_start: self.line_start,
        }
        .excerpt(offset)
    }
}

/// Bytes at the stream's offset `dropped`, after `lines` lines, the one
/// they begin on starting at `line_start`: what [`Buf::excerpt`] reads, and
/// an input all in memory (`dropped`, `lines` and `line_start` 0).
pub(crate) struct Lines<'b> {
    pub(crate) bytes: &'b [u8],
    pub(crate) dropped: usize,
    pub(crate) lines: usize,
    pub(crate) line_start: usize,
}

impl Lines<'_> {
    /// The line the stream position `offset` is on, if the bytes hold it.
    pub(crate) fn excerpt(&self, offset: usize) -> Option<crate::error::Excerpt> {
        let at = offset.checked_sub(self.dropped)?;
        let bytes = self.bytes;
        if at > bytes.len() {
            return None;
        }
        let before = &bytes[..at];
        let line = self.lines + count_lines(before) + 1;
        let (start, whole) = match memchr::memrchr(b'\n', before) {
            Some(i) => (i + 1, true),
            None => (0, self.line_start == self.dropped),
        };
        let end = memchr::memchr(b'\n', &bytes[at..]).map_or(bytes.len(), |i| at + i);
        let mut line_bytes = &bytes[start..end];
        if let [rest @ .., b'\r'] = line_bytes {
            line_bytes = rest;
        }
        let text = String::from_utf8_lossy(line_bytes).into_owned();
        let prefix = String::from_utf8_lossy(&bytes[start..at.min(start + line_bytes.len())]);
        let mut pos = prefix.len().min(text.len());
        while !text.is_char_boundary(pos) {
            pos -= 1;
        }
        let column = if whole {
            text[..pos].chars().count() + 1
        } else {
            offset - self.line_start + 1
        };
        Some(crate::error::Excerpt {
            line,
            column,
            text,
            at: pos,
        })
    }
}

/// `\n` in `b`. Counted in `u8` over runs of 255 bytes, a shape the compiler
/// turns into a vector loop: `memchr_iter` pays per match, and a plain
/// `filter().count()` per byte - 3.5 instructions a byte, a fifth of a
/// 1BRC row's parse.
fn count_lines(b: &[u8]) -> usize {
    b.chunks(255)
        .map(|c| c.iter().map(|&x| (x == b'\n') as u8).sum::<u8>() as usize)
        .sum()
}

/// How `parse_<rule>_reader` reads: the size of a read, and the bound on what
/// may follow the last boundary.
///
/// The buffer holds at most `max_frame + block` bytes. An input in which more
/// than `max_frame` bytes follow the last boundary is an error at the offset
/// where they begin - not a buffer that grows with the input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reading {
    /// Bytes asked of the reader per step; `0` is read as `1`.
    pub block: usize,
    /// The longest stretch without a boundary that is waited out.
    pub max_frame: usize,
    /// How many buffers a `#[stream]` reader's pool holds (Nikaia's
    /// ADR-stream-buffers-v1 D3): the one read into, the one what is left of
    /// it moves to when a view holds it (D8), and one for each further
    /// buffer the caller holds views of at once. At least 2. A buffer is
    /// allocated when it is first needed, so a pool larger than is used
    /// costs nothing.
    pub buffers: usize,
}

impl Default for Reading {
    /// Blocks of 1 MiB, frames of up to 16 MiB, a pool of four buffers.
    fn default() -> Self {
        Reading {
            block: 1 << 20,
            max_frame: 1 << 24,
            buffers: 4,
        }
    }
}

/// The driver behind `parse_<rule>_reader`: read `reader` in blocks, hand
/// each run of whole frames - the bytes up to just past the last `boundary` -
/// to `parse`, and fold the results with `merge`, in input order.
///
/// `parse` gets the bytes alone and answers with its value and the number of
/// items it accepted; an error it returns is moved from the block's offsets
/// and item numbers to the stream's. At the end the rest is parsed whether or
/// not it ends in a boundary, as the last piece of an input is; a rest left
/// empty is not parsed, unless the whole input was empty.
pub fn fold_reader<R, T, P, M>(
    mut reader: R,
    boundary: &str,
    reading: Reading,
    mut parse: P,
    merge: M,
) -> Result<T, ParseError>
where
    R: Read,
    P: FnMut(&[u8]) -> Result<(T, usize), ParseError>,
    M: Fn(T, T) -> T,
{
    let boundary = boundary.as_bytes();
    let block = reading.block.max(1);
    let mut buf = Buf::default();
    // Where what is not parsed yet begins in `buf`; before it, at most the
    // start of its line, kept for an error's excerpt.
    let mut start = 0usize;
    // No boundary starts in `buf[start..]` before this: what was searched.
    let mut searched = 0usize;
    let mut acc: Option<T> = None;
    // Items accepted in the blocks before, to number an error's from.
    let mut items = 0usize;
    let mut eof = false;
    loop {
        let target = buf.len() + block;
        while buf.len() < target && !eof {
            let len = buf.len();
            match buf.read_from(&mut reader, target - len) {
                Ok(0) => eof = true,
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(at(buf.dropped + len, format_args!("read failed: {e}"))),
            }
        }
        let rest = buf.len() - start;
        let cut = if eof {
            rest
        } else {
            match memchr::memmem::rfind(&buf.bytes()[start + searched..], boundary) {
                Some(i) => searched + i + boundary.len(),
                None => {
                    if rest > reading.max_frame {
                        return Err(no_boundary(buf.dropped + start, reading.max_frame));
                    }
                    // A boundary may begin in the last bytes and end in the
                    // next block.
                    searched = rest.saturating_sub(boundary.len().saturating_sub(1));
                    continue;
                }
            }
        };
        if rest - cut > reading.max_frame {
            return Err(no_boundary(buf.dropped + start + cut, reading.max_frame));
        }
        if cut > 0 || (eof && acc.is_none()) {
            let origin = buf.dropped + start;
            let (v, n) = parse(&buf.bytes()[start..start + cut]).map_err(|mut e| {
                if !e.is_undiagnosed() {
                    e.offset += origin;
                    e.excerpt = buf.excerpt(e.offset);
                }
                super::renumber(e, items)
            })?;
            items += n;
            acc = Some(match acc {
                Some(a) => merge(a, v),
                None => v,
            });
        }
        if eof {
            return Ok(acc.expect("the last step parses when nothing was parsed before"));
        }
        start += cut;
        searched = 0;
        let gone = buf.droppable(start, reading.max_frame);
        // Nothing views this buffer: it is moved within.
        buf.drop_front(gone)
            .expect("no view holds a frame reader's buffer");
        start -= gone;
    }
}

/// A block of a text grammar, checked as UTF-8 - the check `&str` input
/// implies, made where the bytes arrive. A bad byte is the error of ADR 25
/// D5, at its offset in the block.
pub fn text_block(block: &[u8]) -> Result<&str, ParseError> {
    std::str::from_utf8(block).map_err(|e| {
        let at = e.valid_up_to();
        let mut s = LocatingSlice::new(block);
        s.next_slice(at);
        ParseError::invalid_utf8(&s, block[at])
    })
}

pub(crate) fn at(offset: usize, message: impl std::fmt::Display) -> ParseError {
    let mut e = ParseError::external(&LocatingSlice::new(&b""[..]), message);
    e.offset = offset;
    e
}

fn no_boundary(offset: usize, max_frame: usize) -> ParseError {
    at(
        offset,
        format_args!("more than {max_frame} bytes without a frame boundary"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fills `buf` with `text`, a byte per read, as a pipe may hand it.
    fn fill(buf: &mut Buf, text: &[u8]) {
        let mut r = text;
        while !r.is_empty() {
            buf.read_from(&mut r, 1).unwrap();
        }
    }

    /// A buffer no view holds is moved within and read into again: no
    /// buffer of the pool besides it is ever made.
    #[test]
    fn a_buffer_no_view_holds_is_reused_in_place() {
        let mut buf = Buf::with_pool(2);
        fill(&mut buf, b"key: va");
        let at = buf.bytes().as_ptr();
        buf.drop_front(5).unwrap();
        fill(&mut buf, b"lue");
        assert_eq!(buf.bytes(), b"value");
        assert_eq!(buf.bytes().as_ptr(), at);
        assert!(buf.spare.is_empty());
    }

    /// A token cut by the end of a held buffer moves to the start of the
    /// next one (ADR-stream-buffers-v1 D8): the view still reads what it
    /// viewed, the token goes on where the next read appends.
    #[test]
    fn a_token_cut_at_a_held_buffers_end_moves_to_the_next_buffers_start() {
        let mut buf = Buf::with_pool(2);
        fill(&mut buf, b"a: 1\nkey: va");
        let held = buf.view(0..4);
        buf.drop_front(5).unwrap();
        assert_eq!(buf.bytes(), b"key: va");
        assert!(!buf.held());
        fill(&mut buf, b"lue\n");
        assert_eq!(buf.bytes(), b"key: value\n");
        assert_eq!(held.bytes(), b"a: 1");
        assert!(!held.same_buffer(&buf.view(0..0)));
        // Lines dropped are counted, as when the buffer moves within.
        assert_eq!(buf.dropped, 5);
        assert_eq!(buf.excerpt(7).unwrap().line, 2);
    }

    /// Nothing before the next step need go for the move: a held buffer
    /// moves whole, so that the next read appends to a buffer no view holds.
    #[test]
    fn a_held_buffer_moves_whole_where_nothing_may_go() {
        let mut buf = Buf::with_pool(2);
        fill(&mut buf, b"abc");
        let held = buf.view(1..2);
        buf.drop_front(0).unwrap();
        fill(&mut buf, b"d");
        assert_eq!(buf.bytes(), b"abcd");
        assert_eq!(held.bytes(), b"b");
    }

    /// A buffer is handed out again only once no view of it is left; while
    /// every buffer of the pool is held there is none, and the pool says so
    /// rather than growing.
    #[test]
    fn a_buffer_is_reused_only_when_no_view_of_it_is_left() {
        let mut buf = Buf::with_pool(3);
        fill(&mut buf, b"one ");
        let first = buf.view(0..3);
        let first_at = first.bytes().as_ptr();
        buf.drop_front(4).unwrap();
        fill(&mut buf, b"two ");
        let second = buf.view(0..3);
        buf.drop_front(4).unwrap();
        fill(&mut buf, b"six ");
        let third = buf.view(0..3);
        // Three buffers, each held: nowhere to move.
        assert_eq!(buf.drop_front(4), Err(PoolFull(3)));
        assert_eq!(buf.bytes(), b"six ");
        // The first one's view goes: that buffer is the next.
        drop(first);
        buf.drop_front(4).unwrap();
        fill(&mut buf, b"ten");
        assert_eq!(buf.bytes(), b"ten");
        assert_eq!(buf.bytes().as_ptr(), first_at);
        assert_eq!((second.bytes(), third.bytes()), (&b"two"[..], &b"six"[..]));
    }

    /// The last buffer given back is the next one taken, so a loop that
    /// holds one item at a time reads into two buffers by turns.
    #[test]
    fn a_loop_that_holds_one_view_at_a_time_uses_two_buffers() {
        let mut buf = Buf::with_pool(4);
        let mut held = None;
        let mut seen = std::collections::HashSet::new();
        for i in 0..100u8 {
            fill(&mut buf, &[b'a' + i % 26, b' ']);
            seen.insert(buf.bytes().as_ptr() as usize);
            held = Some(buf.view(0..1));
            buf.drop_front(2).unwrap();
        }
        assert_eq!(held.unwrap().bytes(), &[b'a' + 99 % 26]);
        assert_eq!(seen.len(), 2);
    }
}
