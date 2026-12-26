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
use winnow::stream::{LocatingSlice, Stream};

/// A read buffer: `data[..filled]` is what has been read. The rest of
/// `data` is zeroed once, when it grows, and it grows only by the room the
/// next read is handed ([`room_for`]): a parse of a few bytes zeroes a few
/// KiB, not a block.
///
/// It also keeps count of the lines it has dropped, so that an error can say
/// where it is when its input is gone ([`Buf::excerpt`]).
#[derive(Default)]
#[doc(hidden)]
pub struct Buf<H: Holes = NoDrops> {
    data: Vec<u8>,
    filled: usize,
    /// Bytes dropped so far: the stream's offset of `data[0]`.
    pub(crate) dropped: usize,
    /// `\n` among them.
    lines: usize,
    /// The stream's offset where the line `data[0]` is on begins.
    line_start: usize,
    /// The last read returned less than it was asked: the end may be next.
    short: bool,
    /// How far [`Buf::droppable`] has looked for a `\n`, and the last one
    /// it found before that: what it looked at it does not look at again,
    /// so that a long line costs one pass, not one per read.
    scanned: usize,
    newline: Option<usize>,
    /// Bytes an `until(t; keep: n)` dropped as they arrived
    /// ([`Buf::skip_through`]): from the index, so many. What lies at or
    /// after the index is that much further on in the stream, until the
    /// front is dropped past it.
    hole: H,
}

/// **Where a buffer keeps what an `until(t; keep: n)` dropped** (ADR 31):
/// [`NoDrops`] in a buffer whose grammar drops nothing, which costs nothing,
/// and [`Drops`] in one whose grammar may - the generated code picks it.
#[doc(hidden)]
pub trait Holes: Default + 'static {
    /// Whether the buffer drops ([`Buffer::SKIPS`]).
    const SKIPS: bool;
    /// What a step's origin carries of the hole ([`Buffer::Hole`]).
    type Hole: Hole;
    /// The hole: its index and length, or `usize::MAX` and 0.
    fn get(&self) -> (usize, usize);
    /// Sets the hole.
    fn set(&mut self, hole: (usize, usize));
    /// The `\n` the hole holds, and the stream offset after the last of
    /// them, or `usize::MAX` without one: what an `until` whose terminator
    /// is not `\n` dropped of other lines, so that lines stay counted.
    fn newlines(&self) -> (usize, usize);
    /// Sets what [`Holes::newlines`] says.
    fn set_newlines(&mut self, newlines: (usize, usize));
}

/// **The hole a step's origin carries** (ADR 31): nothing in a buffer that
/// never drops, so its steps move a position as they did before, and the
/// hole's index and length in one that may.
#[doc(hidden)]
pub trait Hole: Copy + 'static {
    /// No hole.
    const NONE: Self;
    /// From the hole's index and length.
    fn new(hole: (usize, usize)) -> Self;
    /// The hole's index and length, or `usize::MAX` and 0.
    fn get(self) -> (usize, usize);
}

impl Hole for () {
    const NONE: Self = ();

    #[inline(always)]
    fn new(_: (usize, usize)) -> Self {}

    #[inline(always)]
    fn get(self) -> (usize, usize) {
        (usize::MAX, 0)
    }
}

impl Hole for (usize, usize) {
    const NONE: Self = (usize::MAX, 0);

    #[inline(always)]
    fn new(hole: (usize, usize)) -> Self {
        hole
    }

    #[inline(always)]
    fn get(self) -> (usize, usize) {
        self
    }
}

/// [`Holes`] of a grammar that drops nothing: there is never a hole.
#[derive(Default, Debug, Clone, Copy)]
#[doc(hidden)]
pub struct NoDrops;

impl Holes for NoDrops {
    const SKIPS: bool = false;
    type Hole = ();

    #[inline(always)]
    fn get(&self) -> (usize, usize) {
        (usize::MAX, 0)
    }

    #[inline(always)]
    fn set(&mut self, hole: (usize, usize)) {
        debug_assert!(hole.0 == usize::MAX, "a buffer without drops got a hole");
    }

    #[inline(always)]
    fn newlines(&self) -> (usize, usize) {
        (0, usize::MAX)
    }

    #[inline(always)]
    fn set_newlines(&mut self, newlines: (usize, usize)) {
        debug_assert!(newlines.0 == 0, "a buffer without drops got a hole");
    }
}

/// [`Holes`] of a grammar with an `until(t; keep: n)`.
#[derive(Debug, Clone, Copy)]
#[doc(hidden)]
pub struct Drops {
    hole: (usize, usize),
    newlines: (usize, usize),
}

impl Default for Drops {
    fn default() -> Self {
        Drops {
            hole: (usize::MAX, 0),
            newlines: (0, usize::MAX),
        }
    }
}

impl Holes for Drops {
    const SKIPS: bool = true;
    type Hole = (usize, usize);

    #[inline(always)]
    fn get(&self) -> (usize, usize) {
        self.hole
    }

    #[inline(always)]
    fn set(&mut self, hole: (usize, usize)) {
        self.hole = hole;
    }

    #[inline(always)]
    fn newlines(&self) -> (usize, usize) {
        self.newlines
    }

    #[inline(always)]
    fn set_newlines(&mut self, newlines: (usize, usize)) {
        self.newlines = newlines;
    }
}

/// Where [`Buf::skip_through`] stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[doc(hidden)]
pub enum Skipped {
    /// At the terminator, which is kept.
    Found,
    /// At the end of the input.
    End,
    /// At a byte that is not UTF-8, at that stream offset.
    Invalid { at: usize, byte: u8 },
}

impl<H: Holes> Buf<H> {
    pub(crate) fn len(&self) -> usize {
        self.filled
    }

    pub(crate) fn bytes(&self) -> &[u8] {
        &self.data[..self.filled]
    }

    /// One read of up to `n` bytes, appended; `Ok(0)` is the end.
    ///
    /// After a read that returned less than it was asked, the next one does
    /// not grow the buffer while it has room: it is most likely the one that
    /// finds the end, and growing for it cost a short input a `realloc`
    /// (`stream_profile list`). Otherwise a read gets room for all of `n`.
    pub(crate) fn read_from(&mut self, reader: &mut impl Read, n: usize) -> std::io::Result<usize> {
        let n = n.max(1);
        let free = self.data.len() - self.filled;
        if free < n && !(self.short && free > 0) {
            self.grow(n);
        }
        let end = (self.filled + n).min(self.data.len());
        let got = reader.read(&mut self.data[self.filled..end])?;
        self.short = got < end - self.filled;
        self.filled += got;
        Ok(got)
    }

    /// The room [`Buf::read_from`] reads up to `n` bytes into, made as it
    /// makes it, for a read made elsewhere ([`Buffer::room`]); what went
    /// there is counted with [`Buf::extend_read`].
    pub(crate) fn room(&mut self, n: usize) -> &mut [u8] {
        let n = n.max(1);
        let free = self.data.len() - self.filled;
        if free < n && !(self.short && free > 0) {
            self.grow(n);
        }
        let end = (self.filled + n).min(self.data.len());
        &mut self.data[self.filled..end]
    }

    /// Room for a read past what has been read, made as [`Buf::read_from`]
    /// makes it for `n` bytes, where there is none.
    pub(crate) fn reserve(&mut self, n: usize) {
        if self.data.len() == self.filled {
            self.grow(n.max(1));
        }
    }

    /// Zeroed room past what has been read for a read of `n` bytes, as
    /// much of it as [`room_for`] gives where there is less: at least
    /// double what there was, so that the moves of a growing buffer stay
    /// within what it holds. What a read of `n` bytes may come to is
    /// allocated with the first of these, so that the room grows in place.
    // Kept out of line, as it was while `Buf` was not generic: inlined, it
    // keeps `read_from` out of the stream's read.
    #[inline(never)]
    fn grow(&mut self, n: usize) {
        let want = room_for(n, self.filled, self.dropped + self.filled);
        if self.data.len() - self.filled < want {
            let need = (self.filled + want).max(self.data.len() * 2);
            if need > self.data.capacity() {
                // A move, at most, of what has been read.
                #[cfg(test)]
                copied::add(self.filled);
                // Room for the whole read is allocated, not zeroed, at
                // once, so that the room growing towards it is not moved.
                let whole = self.filled.saturating_add(n).max(need);
                self.data.reserve_exact(whole - self.data.len());
            }
            self.data.resize(need, 0);
        }
    }

    /// What has been read, and the room past it to read into while that is
    /// viewed ([`Buf::extend_read`] counts what went there).
    pub(crate) fn split_tail(&mut self) -> (&[u8], &mut [u8]) {
        let (read, tail) = self.data.split_at_mut(self.filled);
        (read, tail)
    }

    /// `got` bytes were read into the room [`Buf::split_tail`] gave, which
    /// was `asked` long.
    pub(crate) fn extend_read(&mut self, got: usize, asked: usize) {
        self.short = got < asked;
        self.filled += got;
    }

    /// How much of the first `k` bytes may go while the line the `k`-th is
    /// on stays, for an error's excerpt: all of them, unless that line began
    /// within `limit` bytes before - a line longer than that is cut, so the
    /// bound on memory holds for one long line too.
    pub(crate) fn droppable(&mut self, k: usize, limit: usize) -> usize {
        let newline = if k >= self.scanned {
            if let Some(i) = memchr::memrchr(b'\n', &self.data[self.scanned..k]) {
                self.newline = Some(self.scanned + i);
            }
            self.scanned = k;
            self.newline
        } else {
            match self.newline {
                Some(i) if i < k => Some(i),
                _ => memchr::memrchr(b'\n', &self.data[..k]),
            }
        };
        match newline {
            Some(i) if k - (i + 1) <= limit => i + 1,
            Some(_) => k,
            None if self.line_start == self.dropped && k <= limit => 0,
            None => k,
        }
    }

    /// Drops the first `k` bytes, counting the lines in them if `lines`.
    /// A hole they reach goes with them, and the lines it holds.
    pub(crate) fn drop_front(&mut self, k: usize, lines: bool) {
        let gone = &self.data[..k];
        if lines {
            self.lines += count_lines(gone);
        }
        let (h, d) = self.hole();
        let (hole_lines, after_hole_line) = self.hole.newlines();
        match memchr::memrchr(b'\n', gone) {
            Some(i) if i >= h => self.line_start = self.dropped + i + 1 + d,
            _ if k >= h && after_hole_line != usize::MAX => self.line_start = after_hole_line,
            Some(i) => self.line_start = self.dropped + i + 1,
            None => {}
        }
        self.dropped += k;
        if k >= h {
            if lines {
                self.lines += hole_lines;
            }
            self.dropped += d;
            self.hole.set((usize::MAX, 0));
            self.hole.set_newlines((0, usize::MAX));
        } else if h != usize::MAX {
            self.hole.set((h - k, d));
        }
        self.scanned = self.scanned.saturating_sub(k);
        self.newline = self.newline.and_then(|i| i.checked_sub(k));
        #[cfg(test)]
        copied::add(self.filled - k);
        self.data.copy_within(k..self.filled, 0);
        self.filled -= k;
    }

    /// The line the stream position `offset` is on, if the buffer still
    /// holds it. On a line with a hole, the column counts bytes, and the
    /// line is shown cut.
    pub(crate) fn excerpt(&self, offset: usize) -> Option<crate::error::Excerpt> {
        let lines = Lines {
            bytes: self.bytes(),
            dropped: self.dropped,
            lines: self.lines,
            line_start: self.line_start,
        };
        let (h, d) = self.hole();
        let at = offset.checked_sub(self.dropped)?;
        if at < h {
            return lines.excerpt(offset);
        }
        let after = self.after_hole(h, d);
        after.excerpt(offset.max(after.dropped))
    }

    /// Past the hole `(h, d)`: the bytes after it, with the lines before it
    /// and in it counted, and the line beginning in the hole or before it -
    /// shown from the hole on, as a line whose start is gone.
    fn after_hole(&self, h: usize, d: usize) -> Lines<'_> {
        let before = &self.data[..h];
        let (hole_lines, after_hole_line) = self.hole.newlines();
        let line_start = if after_hole_line != usize::MAX {
            after_hole_line
        } else {
            match memchr::memrchr(b'\n', before) {
                Some(n) => self.dropped + n + 1,
                None => self.line_start,
            }
        };
        Lines {
            bytes: &self.data[h..self.filled],
            dropped: self.dropped + h + d,
            lines: self.lines + count_lines(before) + hole_lines,
            line_start,
        }
    }

    /// The hole ([`Buf::skip_through`]): its index and length, or
    /// `usize::MAX` and 0.
    #[inline(always)]
    pub(crate) fn hole(&self) -> (usize, usize) {
        self.hole.get()
    }

    /// **Drops what arrives up to the terminator** of an `until(t; keep:
    /// n)` (ADR 31): what lies from `from` on is dropped, and what is read
    /// after it, until the first of `spec`'s bytes, which stays at `from` -
    /// with a `\r` before it, for `line_ending`. Memory stays at what was
    /// read plus a block, however far the terminator is. For text the bytes
    /// dropped are checked as UTF-8, as they would have been read. What went
    /// is the buffer's hole; there is none before.
    pub(crate) fn skip_through(
        &mut self,
        reader: &mut impl Read,
        from: usize,
        spec: &super::stream::Skip,
        block: usize,
        text: bool,
    ) -> std::io::Result<Skipped> {
        debug_assert!(self.hole.get().0 == usize::MAX && from <= self.filled);
        let mut gone = 0;
        // The lines dropped: `\n` is not among the terminators of an
        // `until(";"; keep: n)`, and the lines after it are counted on.
        let mut newlines = (0, usize::MAX);
        let out = loop {
            let region = &self.data[from..self.filled];
            let (mut cut, found) = match spec.find(region) {
                Some(j) if spec.cr && j > 0 && region[j - 1] == b'\r' => (j - 1, true),
                Some(j) => (j, true),
                None if spec.cr && region.last() == Some(&b'\r') => (region.len() - 1, false),
                None => (region.len(), false),
            };
            if text {
                if let Err(e) = std::str::from_utf8(&region[..cut]) {
                    // A character cut short is whole only at the end of
                    // what has come; before a terminator it is not UTF-8.
                    if e.error_len().is_some() || cut < region.len() {
                        let v = e.valid_up_to();
                        break Skipped::Invalid {
                            at: self.dropped + from + gone + v,
                            byte: region[v],
                        };
                    }
                    cut = e.valid_up_to();
                }
            }
            let dropped = &self.data[from..from + cut];
            if let Some(j) = memchr::memrchr(b'\n', dropped) {
                newlines.0 += count_lines(dropped);
                newlines.1 = self.dropped + from + gone + j + 1;
            }
            self.data.copy_within(from + cut..self.filled, from);
            self.filled -= cut;
            gone += cut;
            if found {
                break Skipped::Found;
            }
            let got = loop {
                match self.read_from(reader, block) {
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    r => break r,
                }
            };
            match got {
                Ok(0) if text && self.filled > from && self.data[from] != b'\r' => {
                    break Skipped::Invalid {
                        at: self.dropped + from + gone,
                        byte: self.data[from],
                    };
                }
                Ok(0) => break Skipped::End,
                Ok(_) => {}
                Err(e) => {
                    if gone > 0 {
                        self.hole.set((from, gone));
                        self.hole.set_newlines(newlines);
                    }
                    return Err(e);
                }
            }
        };
        if gone > 0 {
            self.hole.set((from, gone));
            self.hole.set_newlines(newlines);
        }
        self.scanned = self.scanned.min(from);
        self.newline = self.newline.filter(|&i| i < from);
        Ok(out)
    }
}

/// **What a `#[stream]` reader reads into** (`rt::stream::Stream`'s `B`):
/// one buffer reused in place ([`Buf`], every entry but one), or a pool of
/// buffers that the items of a held parse may keep ([`Pool`](super::Pool),
/// `parse_<rule>_reader_each_held`); [`Shelved`] is `Buf` with a store for
/// the text actions shelve (ADR 30). Positions are the stream's, less the
/// offset of the first byte still kept; a buffer that drops bytes from the
/// front says by how much ([`Buffer::reclaim`]), and the stream moves its
/// positions back by as much.
#[doc(hidden)]
pub trait Buffer {
    /// An empty one, for a stream read as `reading` says, whose errors say
    /// `positions` ([`ParseContext::positions`](crate::ParseContext::positions)).
    fn with(reading: &Reading, positions: crate::Positions) -> Self;
    /// The end of what has been read.
    fn end(&self) -> usize;
    /// Bytes `start..end`, `end` at most [`Buffer::end`], and whether they
    /// are in the buffer read into now. A start in a buffer read before,
    /// still kept, gives that buffer's bytes up to where a step could see
    /// when the stream left it - all a step that began there saw.
    fn window(&self, start: usize, end: usize) -> (&[u8], bool);
    /// What a step is handed of the buffer its window is in, for the hold
    /// of its items and the text its actions shelve: nothing (`()`) where
    /// no item is kept and nothing shelved, a
    /// [`Shelf`](super::stream::Shelf) in a held parse, the store of
    /// [`Shelved`].
    type Shelf<'w>: Copy
    where
        Self: 'w;
    /// The shelf of the buffer the bytes at `start` are in.
    fn shelf(&self, start: usize) -> Self::Shelf<'_>;
    /// How much of the first `k` bytes may go while the line the `k`-th is
    /// on stays, for an error's excerpt; see [`Buf::droppable`].
    fn droppable(&mut self, k: usize, limit: usize) -> usize;
    /// Drops what lies before `keep` where that costs no more than it
    /// saves - a move within the buffer only of a block or more - and says
    /// how much went.
    /// `lines` says whether the lines in what goes are counted
    /// ([`ParseContext::positions`](crate::ParseContext::positions)); it is
    /// asked only when something goes.
    fn reclaim(&mut self, keep: usize, block: usize, lines: impl FnOnce() -> bool) -> usize;
    /// One read of up to `n` bytes, appended; `Ok(0)` is the end. The next
    /// step starts at `pos`, a step can see up to `visible`, and the stream
    /// still needs what lies from `keep` on.
    fn read_from(
        &mut self,
        reader: &mut impl Read,
        n: usize,
        keep: usize,
        pos: usize,
        visible: usize,
    ) -> std::io::Result<usize>;
    /// The room [`Buffer::read_from`] would read into, for a read the
    /// stream's caller makes ([`Stream::refill`](super::stream::Stream::refill)):
    /// made as it makes it, failing where it fails. What went there is
    /// counted with [`Buffer::extend_read`], `asked` the room's length.
    fn room(
        &mut self,
        n: usize,
        keep: usize,
        pos: usize,
        visible: usize,
    ) -> std::io::Result<&mut [u8]>;
    /// Room for a read past what has been read where there is none, as
    /// [`Buffer::read_from`] would make it, and fails where it would.
    fn reserve(&mut self, n: usize, keep: usize, pos: usize, visible: usize)
        -> std::io::Result<()>;
    /// Bytes `start..end` of the buffer read into now, the room past what
    /// has been read, to read into while they are viewed, and the hold on
    /// the buffer.
    fn split_window(&mut self, start: usize, end: usize) -> (&[u8], &mut [u8], Self::Shelf<'_>);
    /// `got` bytes went into the room [`Buffer::split_window`] gave, which
    /// was `asked` long.
    fn extend_read(&mut self, got: usize, asked: usize);
    /// The line the stream position `offset` is on, if it is still kept.
    fn excerpt(&self, offset: usize) -> Option<crate::error::Excerpt>;
    /// Where the byte at `start` lies among the lines of the stream, for the
    /// errors a step whose window begins there makes itself
    /// ([`recover_with`](super::recover_with())).
    fn place(&self, start: usize) -> super::Place;
    /// Whether [`Buffer::skip_through`] drops: a buffer whose kept items
    /// may view what it holds does not.
    const SKIPS: bool = false;
    /// What a step's origin carries of the hole: `()` where [`Buffer::SKIPS`]
    /// is false.
    type Hole: Hole;
    /// The bytes an `until(t; keep: n)` dropped ([`Buf::hole`]): from that
    /// index, so many; `usize::MAX` and 0 where there are none.
    #[inline(always)]
    fn hole(&self) -> (usize, usize) {
        (usize::MAX, 0)
    }
    /// [`Buf::skip_through`], where [`Buffer::SKIPS`].
    fn skip_through(
        &mut self,
        _reader: &mut impl Read,
        _from: usize,
        _spec: &super::stream::Skip,
        _block: usize,
        _text: bool,
    ) -> std::io::Result<Skipped> {
        unreachable!("only a buffer that skips is asked to")
    }
}

impl<H: Holes> Buffer for Buf<H> {
    #[inline(always)]
    fn with(_: &Reading, _: crate::Positions) -> Self {
        // Whether lines are counted is asked where bytes go
        // ([`Buffer::reclaim`]), not kept here: a stream that drops nothing
        // pays nothing for the choice.
        Buf::default()
    }

    #[inline(always)]
    fn end(&self) -> usize {
        self.filled
    }

    #[inline(always)]
    fn window(&self, start: usize, end: usize) -> (&[u8], bool) {
        (&self.data[start..end], true)
    }

    type Shelf<'w> = ();

    #[inline(always)]
    fn shelf(&self, _: usize) {}

    #[inline(always)]
    fn droppable(&mut self, k: usize, limit: usize) -> usize {
        Buf::droppable(self, k, limit)
    }

    #[inline(always)]
    fn reclaim(&mut self, keep: usize, block: usize, lines: impl FnOnce() -> bool) -> usize {
        if keep >= block {
            self.drop_front(keep, lines());
            keep
        } else {
            0
        }
    }

    #[inline(always)]
    fn read_from(
        &mut self,
        reader: &mut impl Read,
        n: usize,
        _: usize,
        _: usize,
        _: usize,
    ) -> std::io::Result<usize> {
        Buf::read_from(self, reader, n)
    }

    fn room(&mut self, n: usize, _: usize, _: usize, _: usize) -> std::io::Result<&mut [u8]> {
        Ok(Buf::room(self, n))
    }

    fn reserve(&mut self, n: usize, _: usize, _: usize, _: usize) -> std::io::Result<()> {
        Buf::reserve(self, n);
        Ok(())
    }

    fn split_window(&mut self, start: usize, end: usize) -> (&[u8], &mut [u8], ()) {
        let (read, tail) = self.split_tail();
        (&read[start..end], tail, ())
    }

    fn extend_read(&mut self, got: usize, asked: usize) {
        Buf::extend_read(self, got, asked);
    }

    fn excerpt(&self, offset: usize) -> Option<crate::error::Excerpt> {
        Buf::excerpt(self, offset)
    }

    fn place(&self, start: usize) -> super::Place {
        let (h, d) = self.hole();
        if start >= h {
            return super::Place::at(self.after_hole(h, d), start - h, None);
        }
        let lines = Lines {
            bytes: self.bytes(),
            dropped: self.dropped,
            lines: self.lines,
            line_start: self.line_start,
        };
        super::Place::at(
            lines,
            start,
            (h != usize::MAX).then(|| self.hole.newlines()),
        )
    }

    const SKIPS: bool = H::SKIPS;
    type Hole = H::Hole;

    #[inline(always)]
    fn hole(&self) -> (usize, usize) {
        Buf::hole(self)
    }

    fn skip_through(
        &mut self,
        reader: &mut impl Read,
        from: usize,
        spec: &super::stream::Skip,
        block: usize,
        text: bool,
    ) -> std::io::Result<Skipped> {
        Buf::skip_through(self, reader, from, spec, block, text)
    }
}

/// **[`Buf`] with a store for the text an action makes** (ADR 30): the
/// buffer of `parse_<rule>_reader_each` and of the `_each` entries in
/// memory, in a grammar whose actions `shelve` - the others keep [`Buf`],
/// whose steps get nothing beside the window. A step gets the store as its
/// shelf, with the window's lifetime; what was put there goes at the next
/// read ([`Buffer::reclaim`]), where the stream drops what it no longer
/// needs - items live one turn here, and nothing the stream keeps across a
/// read views a window. An input all in memory reads once, so its texts
/// live as long as the parse.
#[derive(Default)]
#[doc(hidden)]
pub struct Shelved<H: Holes = NoDrops> {
    buf: Buf<H>,
    texts: super::pool::Texts,
}

impl<H: Holes> Buffer for Shelved<H> {
    fn with(reading: &Reading, positions: crate::Positions) -> Self {
        Shelved {
            buf: Buf::with(reading, positions),
            texts: super::pool::Texts::default(),
        }
    }

    #[inline(always)]
    fn end(&self) -> usize {
        self.buf.end()
    }

    #[inline(always)]
    fn window(&self, start: usize, end: usize) -> (&[u8], bool) {
        Buffer::window(&self.buf, start, end)
    }

    type Shelf<'w> = &'w super::pool::Texts;

    #[inline(always)]
    fn shelf(&self, _: usize) -> &super::pool::Texts {
        &self.texts
    }

    #[inline(always)]
    fn droppable(&mut self, k: usize, limit: usize) -> usize {
        Buf::droppable(&mut self.buf, k, limit)
    }

    #[inline(always)]
    fn reclaim(&mut self, keep: usize, block: usize, lines: impl FnOnce() -> bool) -> usize {
        self.texts.clear();
        Buffer::reclaim(&mut self.buf, keep, block, lines)
    }

    #[inline(always)]
    fn read_from(
        &mut self,
        reader: &mut impl Read,
        n: usize,
        keep: usize,
        pos: usize,
        visible: usize,
    ) -> std::io::Result<usize> {
        Buffer::read_from(&mut self.buf, reader, n, keep, pos, visible)
    }

    fn room(
        &mut self,
        n: usize,
        keep: usize,
        pos: usize,
        visible: usize,
    ) -> std::io::Result<&mut [u8]> {
        Buffer::room(&mut self.buf, n, keep, pos, visible)
    }

    fn reserve(
        &mut self,
        n: usize,
        keep: usize,
        pos: usize,
        visible: usize,
    ) -> std::io::Result<()> {
        Buffer::reserve(&mut self.buf, n, keep, pos, visible)
    }

    fn split_window(
        &mut self,
        start: usize,
        end: usize,
    ) -> (&[u8], &mut [u8], &super::pool::Texts) {
        let (read, tail, ()) = Buffer::split_window(&mut self.buf, start, end);
        (read, tail, &self.texts)
    }

    fn extend_read(&mut self, got: usize, asked: usize) {
        Buffer::extend_read(&mut self.buf, got, asked);
    }

    fn excerpt(&self, offset: usize) -> Option<crate::error::Excerpt> {
        Buffer::excerpt(&self.buf, offset)
    }

    fn place(&self, start: usize) -> super::Place {
        Buffer::place(&self.buf, start)
    }

    const SKIPS: bool = H::SKIPS;
    type Hole = H::Hole;

    #[inline(always)]
    fn hole(&self) -> (usize, usize) {
        Buf::hole(&self.buf)
    }

    fn skip_through(
        &mut self,
        reader: &mut impl Read,
        from: usize,
        spec: &super::stream::Skip,
        block: usize,
        text: bool,
    ) -> std::io::Result<Skipped> {
        self.texts.clear();
        Buf::skip_through(&mut self.buf, reader, from, spec, block, text)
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
            truncated: !whole,
        })
    }
}

/// **The most of a line a stream keeps for an error's excerpt** before the
/// first byte it still needs. A line that began further back is dropped up
/// to there like any other byte, and its excerpt starts where the bytes
/// still kept do ([`Excerpt::truncated`](crate::error::Excerpt::truncated)):
/// keeping the whole line - up to `max_frame` on input without a newline -
/// moved and held all of it at every read for the few bytes before the
/// error an excerpt shows (`span::caret_line` shows 48 characters before
/// the caret; 256 bytes hold them in any UTF-8).
pub(crate) const LINE_KEPT: usize = 256;

/// The bytes a reader's buffers moved or copied on this thread, and how
/// many times, for the tests that count them.
#[cfg(test)]
pub(crate) mod copied {
    use std::cell::Cell;

    thread_local! {
        static COPIED: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
    }

    /// A move or copy of `n` bytes.
    pub(crate) fn add(n: usize) {
        COPIED.with(|c| {
            let (bytes, times) = c.get();
            c.set((bytes + n, times + 1));
        });
    }

    /// The bytes moved or copied since the last call, and how many times.
    pub(crate) fn take() -> (usize, usize) {
        COPIED.with(|c| c.replace((0, 0)))
    }
}

/// `\n` in `b`. Every byte a stream drops passes through here once
/// (`Buf::drop_front`; in the pool, `drop_behind` and `go_on`),
/// and an error's excerpt counts what lies before it on its line
/// ([`Lines::excerpt`]).
///
/// From [`COUNT_BY_MEMCHR`] bytes on, where memchr has a vector count (x86-64
/// with AVX2 or SSE2, aarch64, wasm32 with `simd128`), that count; below it,
/// or on any other target, where memchr counts a byte at a time, `u8` sums
/// over runs of 255 bytes, which the compiler vectorizes itself.
#[inline]
pub(crate) fn count_lines(b: &[u8]) -> usize {
    if MEMCHR_COUNTS && b.len() >= COUNT_BY_MEMCHR {
        count_lines_memchr(b)
    } else {
        count_lines_sums(b)
    }
}

/// Whether memchr's `count` is a vector count on this target, rather than
/// its byte-at-a-time fallback (`memchr::arch::all`), which is several
/// times slower than [`count_lines_sums`].
const MEMCHR_COUNTS: bool = cfg!(any(
    target_arch = "x86_64",
    target_arch = "aarch64",
    all(target_arch = "wasm32", target_feature = "simd128"),
));

/// From how many bytes memchr's count beats the `u8` sums. Measured with
/// AVX2, in cache: even around 1 KiB, 10-15 % faster from 4 KiB on, and
/// below 1 KiB slower, up to 2.7 times at 32 bytes (its setup, and the
/// unaligned head it counts a byte at a time).
const COUNT_BY_MEMCHR: usize = 1024;

/// `\n` in `b`, with memchr's count.
fn count_lines_memchr(b: &[u8]) -> usize {
    memchr::memchr_iter(b'\n', b).count()
}

/// `\n` in `b`, counted in `u8` over runs of 255 bytes, a shape the compiler
/// turns into a vector loop; a plain `filter().count()` is not.
fn count_lines_sums(b: &[u8]) -> usize {
    b.chunks(255)
        .map(|c| c.iter().map(|&x| (x == b'\n') as u8).sum::<u8>() as usize)
        .sum()
}

/// The room a read is handed when there is not enough zeroed room past what
/// has been read: none below a page.
pub(crate) const FIRST_ROOM: usize = 4096;

/// How many times what has been read the room grows to. Sixteen, not two:
/// a reader that fills each room reaches a 1 MiB block in three reads, not
/// nine, so the first block of a long input is not copied in pieces (each
/// below `memcpy`'s large-copy path), and a parse of `m` bytes still zeroes
/// at most `16 m` past the first room.
pub(crate) const ROOM_GROWTH: usize = 16;

/// **How much room to zero for a read of `n` bytes** into a buffer holding
/// `filled` bytes, after `read` bytes of the stream: all of `n` once the
/// input has turned out as long as that, else up to a buffer of
/// [`ROOM_GROWTH`] times what has been read, and of [`FIRST_ROOM`] at first.
/// The bound is on the buffer, not on the room past `filled`, so that the
/// buffer grows to 4 KiB, 64 KiB, 1 MiB, not to 68 KiB and 1 MiB + 68 KiB;
/// it leaves room, since `filled <= read`. A
/// `std::io::Read` may only be handed initialised bytes, so a buffer zeroes
/// the room it hands; grown like this, a parse of `m` bytes zeroes `O(m)`,
/// not a block (`Reading::block`, 1 MiB by default) per parse.
#[inline]
pub(crate) fn room_for(n: usize, filled: usize, read: usize) -> usize {
    n.min(read.saturating_mul(ROOM_GROWTH).max(FIRST_ROOM) - filled)
}

/// How `parse_<rule>_reader` reads: the size of a read, and the bound on what
/// may follow the last boundary.
///
/// The buffer holds at most `max_frame + block` bytes. An input in which more
/// than `max_frame` bytes follow the last boundary is an error at the offset
/// where they begin - not a buffer that grows with the input.
///
/// Not exhaustive: build it from [`Reading::new`] or [`Reading::default`] and
/// set the fields to change, so that a field added later breaks no caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Reading {
    /// Bytes asked of the reader per step; `0` is read as `1`. The first
    /// reads of a stream are asked less where the buffer has no zeroed room
    /// for a block yet: sixteen times what has been read so far, and 4 KiB
    /// at first, so that a short input does not zero a block of room.
    pub block: usize,
    /// The longest stretch without a boundary that is waited out.
    pub max_frame: usize,
    /// For `parse_<rule>_reader_each_held` only: how many buffers the items
    /// `each` keeps ([`Hold::keep`](crate::rt::Hold::keep)) may hold that the
    /// stream has done reading. While they hold that many and the stream
    /// needs another buffer, the parse waits until a [`Sent`](crate::rt::Sent)
    /// item is dropped on another thread; where items
    /// [`Kept`](crate::rt::Kept) on the parsing thread hold every buffer
    /// that could come back, it fails instead of waiting for good. At least 1.
    /// Every other entry reads into one buffer and ignores it.
    ///
    /// Exactly: it fails only where the kept items view more than `buffers`
    /// buffers besides the one being read into. Each buffer takes in at
    /// least half a block of input no other buffer holds, so a caller that
    /// keeps on the parsing thread only items that began within
    /// `(buffers - 1) * block / 2` bytes before the item just shown never
    /// fails.
    pub buffers: usize,
    /// Whether a step that spans more than a [`block`](Reading::block)
    /// reads on - until as much again as it spans has come, the lookahead
    /// is full or the input ends - before it is parsed again. On by default:
    /// a step is parsed again from its start, and a long item read in short
    /// reads (a pipe hands over 64 KiB a read) would otherwise be parsed
    /// once per read, its time growing with the square of its length.
    ///
    /// Turn it off ([`with_read_on(false)`](Reading::with_read_on)) for a
    /// source that sends an item longer than a block and then waits for an
    /// answer - a request and its reply over one connection: the stream
    /// would wait for bytes that only come after the reply, and hand over
    /// the item only when the input ends. A step of at most a block is
    /// parsed again after every read either way.
    pub read_on: bool,
}

impl Reading {
    /// Blocks of `block` bytes, frames of up to `max_frame`, four
    /// [`buffers`](Reading::buffers), and a long step that
    /// [reads on](Reading::read_on).
    pub const fn new(block: usize, max_frame: usize) -> Self {
        Reading {
            block,
            max_frame,
            buffers: 4,
            read_on: true,
        }
    }

    /// The same with `buffers` [buffers](Reading::buffers).
    pub const fn with_buffers(self, buffers: usize) -> Self {
        Reading { buffers, ..self }
    }

    /// The same with [`read_on`](Reading::read_on) as given.
    pub const fn with_read_on(self, read_on: bool) -> Self {
        Reading { read_on, ..self }
    }
}

impl Default for Reading {
    /// Blocks of 1 MiB, frames of up to 16 MiB, four buffers, reading on.
    fn default() -> Self {
        Reading::new(1 << 20, 1 << 24)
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
///
/// The lines in what is dropped are counted, for an error's
/// [`Excerpt::line`](crate::Excerpt::line); [`fold_reader_as`] says whether.
pub fn fold_reader<R, T, P, M>(
    reader: R,
    boundary: &str,
    reading: Reading,
    parse: P,
    merge: M,
) -> Result<T, ParseError>
where
    R: Read,
    P: FnMut(&[u8]) -> Result<(T, usize), ParseError>,
    M: Fn(T, T) -> T,
{
    fold_reader_as(
        reader,
        boundary,
        reading,
        crate::Positions::Lines,
        parse,
        merge,
    )
}

/// [`fold_reader`] whose errors say `positions`
/// ([`ParseContext::positions`](crate::ParseContext::positions)): with
/// [`Offsets`](crate::Positions::Offsets) no line is counted in what is
/// dropped, and an error's [`Excerpt::line`](crate::Excerpt::line) is 0.
pub fn fold_reader_as<R, T, P, M>(
    mut reader: R,
    boundary: &str,
    reading: Reading,
    positions: crate::Positions,
    mut parse: P,
    merge: M,
) -> Result<T, ParseError>
where
    R: Read,
    P: FnMut(&[u8]) -> Result<(T, usize), ParseError>,
    M: Fn(T, T) -> T,
{
    let lines = positions.counts_lines();
    let boundary = boundary.as_bytes();
    let block = reading.block.max(1);
    let mut buf = Buf::<NoDrops>::default();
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
                    // Uncounted, the line's number is not known: 0.
                    e.excerpt = buf.excerpt(e.offset).map(|x| crate::Excerpt {
                        line: if lines { x.line } else { 0 },
                        ..x
                    });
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
        let gone = buf.droppable(start, reading.max_frame.min(LINE_KEPT));
        buf.drop_front(gone, lines);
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
    use crate::Shelves;
    use std::io::Cursor;

    /// Both counts behind `count_lines` count every `\n`: at every length
    /// around the vector widths and the switch between them, at every
    /// density, from every alignment, the ends included.
    #[test]
    fn count_lines_counts_every_newline() {
        let lengths: Vec<usize> = if cfg!(miri) {
            (0..70)
                .chain(COUNT_BY_MEMCHR - 2..COUNT_BY_MEMCHR + 2)
                .collect()
        } else {
            (0..600)
                .chain(COUNT_BY_MEMCHR - 70..COUNT_BY_MEMCHR + 70)
                .collect()
        };
        let offsets = if cfg!(miri) { 0..2 } else { 0..33 };
        for every in [1, 2, 3, 15, 31, 32, 33, 64, 255, 256, usize::MAX] {
            let most = lengths.iter().max().unwrap() + offsets.end;
            let bytes: Vec<u8> = (0..most)
                .map(|i| {
                    if every != usize::MAX && i % every == every - 1 {
                        b'\n'
                    } else {
                        b'a'
                    }
                })
                .collect();
            for at in offsets.clone() {
                for &len in &lengths {
                    let b = &bytes[at..at + len];
                    let naive = b.iter().filter(|&&x| x == b'\n').count();
                    let counts = (count_lines(b), count_lines_sums(b), count_lines_memchr(b));
                    assert_eq!(
                        counts,
                        (naive, naive, naive),
                        "len {len} from {at}, a newline every {every}"
                    );
                }
            }
        }
    }

    /// Texts, under Miri as well: fewer, which checks the same paths.
    const TEXTS: usize = if cfg!(miri) { 40 } else { 1000 };

    /// A text shelved in a step is viewed as long as the window is, while
    /// the steps after it shelve more: the store grows, the texts stay
    /// where they were put.
    #[test]
    fn a_shelved_text_stays_while_more_is_put() {
        let mut buf = Shelved::<NoDrops>::with(&Reading::new(8, 64), crate::Positions::Lines);
        let input = b"abcdefgh";
        let mut data = Cursor::new(&input[..]);
        assert_eq!(buf.read_from(&mut data, 8, 0, 0, 0).unwrap(), 8);
        let (window, _, mut shelf) = buf.split_window(0, 8);
        let first = shelf.shelve(String::from("first")).unwrap();
        let rest: Vec<&str> = (0..TEXTS)
            .map(|i| shelf.shelve(format!("text {i}")).unwrap())
            .collect();
        assert_eq!(first, "first");
        for (i, t) in rest.iter().enumerate() {
            assert_eq!(*t, format!("text {i}"));
        }
        assert_eq!(window, input);
        assert_eq!(buf.texts.len(), TEXTS + 1);
    }

    /// An empty text is no text: it views nothing and keeps nothing.
    #[test]
    fn an_empty_text_keeps_nothing() {
        let mut buf = Shelved::<NoDrops>::with(&Reading::new(8, 64), crate::Positions::Lines);
        let mut shelf = buf.shelf(0);
        assert_eq!(shelf.shelve(String::new()).unwrap(), "");
        assert_eq!(shelf.shelve(String::from("x")).unwrap(), "x");
        assert_eq!(shelf.shelve(String::new()).unwrap(), "");
        assert_eq!(buf.texts.len(), 1);
    }

    /// The texts go at the next read (`reclaim`), whether bytes go with
    /// them or not, and the store takes more after.
    #[test]
    fn the_texts_go_at_the_next_read() {
        let mut buf = Shelved::<NoDrops>::with(&Reading::new(4, 64), crate::Positions::Lines);
        let input = b"abcdefghijkl";
        let mut data = Cursor::new(&input[..]);
        buf.read_from(&mut data, 4, 0, 0, 0).unwrap();
        for i in 0..TEXTS {
            buf.shelf(0).shelve(format!("t{i}")).unwrap();
        }
        // Nothing dropped, the texts all the same.
        assert_eq!(buf.reclaim(0, 4, || true), 0);
        assert_eq!(buf.texts.len(), 0);
        buf.read_from(&mut data, 4, 0, 4, 4).unwrap();
        let t = buf.shelf(4).shelve(String::from("after")).unwrap();
        assert_eq!(t, "after");
        // A block dropped, with the texts.
        assert_eq!(buf.reclaim(4, 4, || true), 4);
        assert_eq!(buf.texts.len(), 0);
        assert_eq!(buf.window(0, 4).0, b"efgh");
        buf.texts.clear();
        assert_eq!(buf.texts.len(), 0);
    }
}
