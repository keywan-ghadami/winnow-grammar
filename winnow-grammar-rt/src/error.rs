//! The error type of the generated parsers - the diagnostics engine.
//!
//! Contract: `docs/adr/adr15-diagnostics.md`. The choice between competing
//! errors follows the same ranking as in syn-grammar (ADR 13 there):
//! **progress, then priority, then aggregation**. In text, progress is a
//! byte offset - `LocatingSlice` provides it for free, so a cursor trick
//! like the one in syn-grammar is not needed.
//!
//! winnow passes errors through `alt` via `ParserError::or` - so it is
//! enough to implement the selection there, and every alternative in the
//! generated code gets it for free. What `alt` does not see are errors
//! discarded by a *successful* backtrack (`x?`, `x*`); for those,
//! [`crate::ParseContext`] carries the furthest failure position along.

use std::fmt;
use winnow::error::{AddContext, EmptyError, FromExternalError, ParserError, StrContext};
use winnow::stream::{AsBStr, Location, Stream};

/// Ordinary parse error.
pub const PRIO_NORMAL: u8 = 0;
/// A labelled alternative (`# "…"`) failed at its boundary.
pub const PRIO_LABELED: u8 = 10;
/// Aggregated expectations of several alternatives (`expected one of: …`).
pub const PRIO_AGGREGATED: u8 = 20;
/// `fail("…")`: beats everything else at the same position.
pub const PRIO_STRUCTURAL: u8 = 50;

/// A parse error with everything that selection and display need.
///
/// Pointer-sized: the content lives in a [`ErrorCore`] on the heap, the fields
/// are reachable via `Deref` (`e.expected`, `e.offset`). An error is the
/// rare path, success the common one - and every closure level of the
/// generated parser holds a `Result<_, ErrMode<ParseError>>` on the stack.
/// With the content inline (around 130 bytes), a 500-fold nested rule ran
/// into a stack overflow in the debug build.
///
/// **An error nobody will read has no content at all** (`None`): what a
/// hand-written parser returns in the fast pass when it asks for its error
/// with [`ParseError::from_input`]. That pass only needs to know *that* the
/// parser failed, and a parser that is tried at every position and usually
/// fails - a number literal, say - would otherwise build an error, with an
/// allocation and the next word of the input, each time, to have it dropped
/// one call later. Reading such an error sees `NOTHING`; changing one gives
/// it content first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError(Option<Box<ErrorCore>>);

/// What an error without content reads as: undiagnosed, with nothing known.
static NOTHING: ErrorCore = ErrorCore {
    offset: 0,
    expected: Vec::new(),
    message: None,
    found: None,
    rule_stack: Vec::new(),
    priority: PRIO_NORMAL,
    undiagnosed: true,
    also: Vec::new(),
    optional: false,
    trivia: false,
    lookahead: false,
    begun_at: None,
    invalid_utf8: None,
    excerpt: None,
    decided: false,
    matched: false,
};

impl std::ops::Deref for ParseError {
    type Target = ErrorCore;
    fn deref(&self) -> &ErrorCore {
        self.0.as_deref().unwrap_or(&NOTHING)
    }
}

impl std::ops::DerefMut for ParseError {
    fn deref_mut(&mut self) -> &mut ErrorCore {
        self.0.get_or_insert_with(|| Box::new(NOTHING.clone()))
    }
}

/// The content of a [`ParseError`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErrorCore {
    /// For SELECTION: byte offset at which things went wrong. Whoever got
    /// further was closer to the intended derivation.
    pub offset: usize,
    /// What was expected at this position, in display form (``"`;`"``,
    /// `"identifier"`, `"function argument"`). Deduplicated.
    pub expected: Vec<String>,
    /// A verbatim message (`fail("…")`, external errors such as
    /// "number too large"). Replaces the `expected` line.
    pub message: Option<String>,
    /// What was actually there: the next word or character. `None` at the
    /// end of input.
    pub found: Option<String>,
    /// The rules in which the error occurred, innermost first. Display only.
    pub rule_stack: Vec<String>,
    /// Rank at the SAME position. See the `PRIO_*` constants.
    pub priority: u8,
    /// `true` only for [`ParseError::undiagnosed`]: the parse failed and
    /// nothing else is known - no position, no expectation.
    pub undiagnosed: bool,
    /// What would *also* have been accepted here, but is not required: the
    /// expectations of a repetition that had already met its minimum, and of
    /// an `x?`. See [`ParseError::merge`].
    pub also: Vec<String>,
    /// This error is an **optional continuation**: the grammar would have
    /// accepted more here and does not insist. Set by
    /// [`ParseContext::record`](crate::ParseContext::record), which is reached
    /// only from `opt_recording` and from a repetition at or above its
    /// minimum - below the minimum the element's error is returned instead,
    /// and a returned error is a requirement.
    pub optional: bool,
    /// Produced inside a `peek(…)` or `not(…)`. Never recorded: a lookahead
    /// consumes nothing and demands nothing, so what fails inside it is a test
    /// that said no rather than an expectation of the grammar at that
    /// position. See [`crate::rt::lookahead`].
    pub lookahead: bool,
    /// Recorded by the implicit whitespace skip. Ranks below every other
    /// optional continuation: the grammar was not looking for trivia here,
    /// it was looking for the next token.
    pub trivia: bool,
    /// Where the attempt that produced this error began, when it was recorded
    /// rather than returned.
    ///
    /// Two requirements at one offset are told apart by how long each has been
    /// open. `fn f() {` … `let x = 1` at end of input wants its `}`, and the
    /// alternative that read the `1` and hoped for a `(` after it wants
    /// something too - but it started two characters ago and the block started
    /// at the beginning of the file. The one that has been open longest is the
    /// structure the reader is actually inside.
    pub begun_at: Option<usize>,
    /// The byte at [`offset`](Self::offset) when the error is that it is
    /// not UTF-8 where a byte grammar made text (ADR 25 D5). The message is
    /// made from it and the offset when it is read, so it stays right when a
    /// piece's error is moved to its place in the whole input.
    pub invalid_utf8: Option<u8>,
    /// Where the error is, for an input that is gone by the time the error
    /// is read: an error of `parse_<rule>_reader` (ADR 27). See
    /// [`ParseError::render_excerpt`].
    pub excerpt: Option<Excerpt>,
    /// An action refused what its alternative had matched and ended the parse
    /// with that ([`Diagnostics::refusal`]). Nothing recorded on the way there
    /// competes with it, however far it got: it was discarded by parts that
    /// matched. See [`ParseError::merge`].
    pub decided: bool,
    /// The pattern matched, and what it matched was refused: a `dec<T>(p)`
    /// whose text is no `T`, an action that failed ([`Diagnostics::external`]).
    /// Such an attempt began even where the error sits at its start, so
    /// [`ParseContext::record`](crate::ParseContext::record) does not take it
    /// for an element that could have stood there.
    #[doc(hidden)]
    pub matched: bool,
}

/// **What an error's position says** (Nikaia's `positions:`,
/// ADR-grammar-variants-v1): its line and column, or its byte offset and
/// column. A parse chooses it on its context
/// ([`ParseContext::positions`](crate::ParseContext::positions)).
///
/// It changes the message alone, never the parse: the match, the items and
/// the failures are the same either way. What it saves is a `#[stream]`
/// reader's pass over every byte it drops to count the newlines in it -
/// with `Offsets` no line is counted, and the error's
/// [`Excerpt::line`] is 0.
///
/// | | in memory | of a stream |
/// |---|---|---|
/// | `Lines` | [`ParseError::render`] | [`ParseError::render_excerpt`] |
/// | `Offsets` | [`ParseError::render_offsets`] | [`ParseError::render_excerpt`] (or [`render_excerpt_offsets`](ParseError::render_excerpt_offsets)) |
///
/// [`ParseError::render_as`] and [`ParseError::render_excerpt_as`] take the
/// choice as a value:
///
/// ```text
/// expected `,`; found unexpected token `x` at line 3, column 6     (Lines)
///    3 |   ab x
///             ^
/// expected `,`; found unexpected token `x` at byte 13, column 6    (Offsets)
///      |   ab x
///             ^
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Positions {
    /// `at line L, column C`: a stream counts the newlines in every byte
    /// it drops. The default.
    #[default]
    Lines,
    /// `at byte N, column C`, `N` the 0-based byte offset from the start of
    /// the input ([`ErrorCore::offset`]); the line is shown under it with a
    /// blank gutter. A stream counts no newline.
    Offsets,
}

impl Positions {
    /// Whether a stream must count the lines it drops for this.
    pub const fn counts_lines(self) -> bool {
        matches!(self, Positions::Lines)
    }
}

/// The line an error of a stream is on, taken while it was still in the
/// buffer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Excerpt {
    /// 1-based, counted in `\n`; 0 where the stream counted no lines
    /// ([`Positions::Offsets`]), and [`ParseError::render_excerpt`] then
    /// says the byte offset instead.
    pub line: usize,
    /// 1-based, in characters - or in bytes where the line began in input
    /// the stream had already dropped ([`truncated`](Excerpt::truncated)).
    pub column: usize,
    /// The line, without its ending, from its start or from the oldest byte
    /// the stream still had; shown lossily where it is not UTF-8.
    pub text: String,
    /// Where the error is in `text`, on a character boundary.
    pub at: usize,
    /// The line began before `text`, in input the stream had dropped: a
    /// stream keeps at most 256 bytes of a line before what it still needs
    /// (`rt::reader::LINE_KEPT`), so a longer line costs no move and no
    /// memory for its excerpt. Rendered with a leading `…`.
    pub truncated: bool,
}

impl ParseError {
    /// Error at the current position of the stream.
    pub fn from_stream<I: Stream + Location + AsBStr>(input: &I) -> Self {
        // `NOTHING` with a position and what is there; cloning it allocates
        // nothing, every field of it being empty.
        ParseError(Some(Box::new(ErrorCore {
            offset: input.current_token_start(),
            found: next_word(input.as_bstr()),
            undiagnosed: false,
            ..NOTHING.clone()
        })))
    }

    /// Error at the current position of a grammar's input, for a
    /// hand-written parser: in full where it will be diagnosed, and without
    /// content in the fast pass, which drops it - see [`ParseError`]. What is
    /// added to one without content ([`add_expected`](Self::add_expected),
    /// [`with_message`](Self::with_message), [`with_priority`](Self::with_priority))
    /// is dropped with it.
    pub fn from_input<S: Clone + std::fmt::Debug, B: crate::rt::Slice>(
        input: &crate::rt::Input<B, S>,
    ) -> Self {
        if input.state.diagnosing {
            Self::from_stream(input)
        } else {
            ParseError(None)
        }
    }

    /// What a step of a deferring stream returns where it needs a read its
    /// caller makes (`rt::stream::Stream::pending`): no failure, and no
    /// allocation - it reads as an undiagnosed error, which nothing on the
    /// way out looks into.
    pub(crate) fn waiting() -> Self {
        ParseError(None)
    }

    /// The content, owned: an error without any reads as [`NOTHING`].
    fn into_core(self) -> ErrorCore {
        match self.0 {
            Some(core) => *core,
            None => NOTHING.clone(),
        }
    }

    /// The error of a fast pass that was not diagnosed
    /// ([`crate::Diagnose::Off`]): the parse failed, and that is all that is
    /// known. Carries no position; [`render`](Self::render) prints the
    /// message alone.
    pub fn undiagnosed() -> Self {
        ParseError(Some(Box::new(ErrorCore {
            message: Some("parse failed; diagnostics are off".to_string()),
            ..NOTHING.clone()
        })))
    }

    /// Whether this is an [`undiagnosed`](Self::undiagnosed) error.
    pub fn is_undiagnosed(&self) -> bool {
        self.undiagnosed
    }

    /// Appends an expectation unless it is already present.
    pub fn add_expected(mut self, what: impl Into<String>) -> Self {
        if self.0.is_none() {
            return self;
        }
        let what = what.into();
        if !self.expected.contains(&what) {
            self.expected.push(what);
        }
        self
    }

    /// Sets a verbatim message.
    pub fn with_message(mut self, message: impl Into<String>) -> Self {
        if self.0.is_none() {
            return self;
        }
        self.message = Some(message.into());
        self
    }

    /// Sets the priority.
    pub fn with_priority(mut self, prio: u8) -> Self {
        if self.0.is_none() {
            return self;
        }
        self.priority = prio;
        self
    }

    /// Marks this error as an action's refusal, for one that places it itself
    /// (at an earlier offset, say) and returns it as a cut. Where the input's
    /// current position is right, [`Diagnostics::refusal`] is all it takes.
    pub fn decided(mut self) -> Self {
        if self.0.is_none() {
            return self;
        }
        self.decided = true;
        self
    }

    /// An error whose parse went on past it decided nothing: a refusal an
    /// action returned as a backtrack ranks like any other error, or it would
    /// hide every failure after it.
    pub(crate) fn undecided(mut self) -> Self {
        // Read first: writing would allocate for an error without a core.
        if self.decided {
            self.decided = false;
        }
        self
    }

    /// Pushes a rule name onto the stack - on the return path, when an outer
    /// rule passes the error on. Immediate repetitions are swallowed.
    pub fn push_rule(&mut self, rule: &str) {
        if self.rule_stack.last().map(String::as_str) != Some(rule) {
            self.rule_stack.push(rule.to_string());
        }
    }

    /// Chooses the more informative of two competing errors.
    ///
    /// 0. **A refusal** ([`decided`](ErrorCore::decided)): an action that ended
    ///    the parse is the error, wherever the other one got to.
    /// 1. **Progress**: whoever got further in the input wins - even against a
    ///    `fail(..)` that came earlier.
    /// 2. **Priority** at the same position: `fail` > aggregation > label >
    ///    default.
    /// 3. On a tie, the expectations are **merged**: two alternatives at the
    ///    same position become `expected one of: …`.
    pub fn merge(mut self, other: Self) -> Self {
        use std::cmp::Ordering::*;
        match (self.decided, other.decided) {
            (true, false) => return self,
            (false, true) => return other,
            _ => {}
        }
        match self.offset.cmp(&other.offset) {
            Greater => return self,
            Less => return other,
            Equal => {}
        }
        // A requirement outranks an optional continuation, whatever either
        // happens to expect. Nothing is dropped: what the optional side would
        // have accepted moves to `also`, for the note under the message.
        //
        // This is the axis that matters, and priority is not it. An `x?` or a
        // met-minimum repetition that expects two things was being promoted to
        // `PRIO_AGGREGATED` and so beat the single expectation the grammar
        // actually required at that position - which is how a missing `,`
        // came to be reported as `expected one of: "//", whitespace`.
        match (self.optional, other.optional) {
            (true, false) => return other.absorbing(self.into_core()),
            (false, true) => return self.absorbing(other.into_core()),
            _ => {}
        }
        // Then trivia, below every other optional continuation. The two are
        // separate axes and both are needed: at the top level of a grammar
        // whose entry rule is a repetition (`program = item*`), *everything*
        // is an optional continuation, so the first test cannot separate the
        // whitespace skip from the `}` the grammar was looking for.
        match (self.trivia, other.trivia) {
            (true, false) => return other.absorbing(self.into_core()),
            (false, true) => return self.absorbing(other.into_core()),
            _ => {}
        }
        // Then how long each has been open. Both are requirements at the same
        // position; the one whose attempt started earlier is the structure the
        // reader is inside, and the other is a guess made two characters ago.
        // Without this, `expected one of: `(`, `{`` - an identifier that could
        // have been a call or a struct literal - outranks the `}` an unclosed
        // block is missing, because two expectations beat one on priority.
        match (self.begun_at, other.begun_at) {
            (Some(a), Some(b)) if a < b => return self.absorbing_also(other.into_core()),
            (Some(a), Some(b)) if b < a => return other.absorbing_also(self.into_core()),
            _ => {}
        }
        // An aggregate is nothing but plain expectations merged at this
        // position, so a further plain expectation joins it rather than losing
        // to it - otherwise which of three alternatives ends up in a note
        // depends on which two `alt` happened to merge first
        // (`i64 | ident | paren(..)` lost its `(`).
        let joins = |a: &Self, b: &Self| {
            a.priority == PRIO_AGGREGATED
                && b.priority == PRIO_NORMAL
                && b.message.is_none()
                && !b.expected.is_empty()
        };
        if !joins(&self, &other) && !joins(&other, &self) {
            match self.priority.cmp(&other.priority) {
                Greater => return self.absorbing_also(other.into_core()),
                Less => return other.absorbing_also(self.into_core()),
                Equal => {}
            }
        }
        let other = other.into_core();
        for e in other.also {
            if !self.also.contains(&e) {
                self.also.push(e);
            }
        }
        for e in other.expected {
            if !self.expected.contains(&e) {
                self.expected.push(e);
            }
        }
        if self.message.is_none() {
            self.message = other.message;
        }
        // The later branch determines the stack - as in syn-grammar, on a tie
        // the most recently recorded one wins.
        if !other.rule_stack.is_empty() {
            self.rule_stack = other.rule_stack;
        }
        if self.expected.len() > 1 {
            self.priority = self.priority.max(PRIO_AGGREGATED);
        }
        self
    }

    /// Takes over what `other` would have accepted, as a note rather than as
    /// an expectation. `self` is the requirement and keeps its own message,
    /// stack and priority.
    fn absorbing(mut self, other: ErrorCore) -> Self {
        for e in other.expected.into_iter().chain(other.also) {
            if !self.expected.contains(&e) && !self.also.contains(&e) {
                self.also.push(e);
            }
        }
        // The stack still follows the rule it always did - the most recently
        // recorded one wins - because where the parse *was* does not depend on
        // which of the two errors names the expectation. A repetition's `in
        // item 4` is the most specific thing anyone knows about this position
        // and is worth more than the enclosing rule's name.
        if !other.rule_stack.is_empty() {
            self.rule_stack = other.rule_stack;
        }
        // Its message is *not* adopted: `headline` prints a message instead of
        // the expectations, so taking one from an optional continuation would
        // hide the requirement - which is the whole of what this is fixing.
        self
    }

    /// [`absorbing`](Self::absorbing) for two errors of the same kind, where
    /// priority already chose which one speaks: the loser's expectations are
    /// still worth naming, as a note.
    ///
    /// Priority decides who holds the message, not what is forgotten. Without
    /// this, two optional continuations at one offset lose one of their
    /// expectations to the other's priority - which is how the `,` of a
    /// missing struct field vanished behind the whitespace skip.
    fn absorbing_also(mut self, other: ErrorCore) -> Self {
        for e in other.expected.into_iter().chain(other.also) {
            if !self.expected.contains(&e) && !self.also.contains(&e) {
                self.also.push(e);
            }
        }
        self
    }

    /// What would also have been accepted here, without the ones a reader
    /// cannot act on.
    ///
    /// Whitespace is dropped: the skip is greedy, so at this offset it has
    /// already taken everything there was, and supplying more only moves the
    /// same failure further along. "Expected whitespace" asks for an edit that
    /// cannot work.
    pub fn also_possible(&self) -> Vec<String> {
        let mut v: Vec<String> = self
            .also
            .iter()
            .filter(|e| *e != "whitespace")
            .filter(|e| !self.expected.contains(e))
            .cloned()
            .collect();
        v.sort();
        v.dedup();
        v
    }

    /// The first line of the message - without position and rule stack.
    pub fn headline(&self) -> String {
        if let Some(b) = self.invalid_utf8 {
            return format!("invalid UTF-8 at byte {}: 0x{b:02x}", self.offset);
        }
        if let Some(m) = &self.message {
            return m.clone();
        }
        // Nothing was required here, so what would have been accepted is all
        // there is to say - better than saying nothing.
        let mut expected = if self.expected.is_empty() {
            self.also_possible()
        } else {
            self.expected.clone()
        };
        expected.sort();
        expected.dedup();
        let expectation = match expected.len() {
            0 => None,
            1 => Some(format!("expected {}", expected[0])),
            _ => Some(format!("expected one of: {}", expected.join(", "))),
        };
        match (&self.found, expectation) {
            (None, Some(e)) => format!("unexpected end of input, {e}"),
            (None, None) => "unexpected end of input".to_string(),
            (Some(f), Some(e)) => format!("{e}; found unexpected token `{f}`"),
            (Some(f), None) => format!("unexpected token `{f}`"),
        }
    }

    /// Line and column (1-based) of [`ErrorCore::offset`] in `source`.
    ///
    /// The same function a grammar's own spans use -
    /// [`span::line_column`](crate::span::line_column).
    ///
    /// `source` is the input as text or as bytes. Over bytes that are not
    /// UTF-8 the line is counted in `\n` bytes and the column in characters of
    /// the line shown lossily (ADR 25 D5).
    pub fn line_column<T: AsRef<[u8]> + ?Sized>(&self, source: &T) -> (usize, usize) {
        match Source::of(source.as_ref(), self.offset) {
            Source::Text(text) => crate::span::line_column(text, self.offset),
            Source::Lossy { line, at, shown } => (line, shown[..at].chars().count() + 1),
        }
    }

    /// How wide the caret should be: the token that was actually found, when
    /// it really is the text at that offset, and one character otherwise.
    ///
    /// `found` is a *rendering* of what is there - `newline` for a `\n`, the
    /// first character for anything unwordlike - so it is used as a width only
    /// when it matches the source verbatim. Everything else gets one caret,
    /// which is never wrong.
    fn caret_width(&self, source: &str) -> usize {
        let offset = self.offset.min(source.len());
        match &self.found {
            Some(f) if source[offset..].starts_with(f.as_str()) => f.chars().count(),
            _ => 1,
        }
    }

    /// The complete message with position, as a user should see it.
    ///
    /// `Display` leaves out the position because winnow's own `ParseError`
    /// (from `Parser::parse`) prepends it along with the source line; whoever
    /// goes through `parse_next` has the source themselves and calls this.
    ///
    /// The line itself is printed under the message, with a caret under the
    /// token that was found:
    ///
    /// ```text
    /// expected `}`; found unexpected token `temp` at line 3, column 5
    ///    3 |     temp: f64,
    ///            ^^^^
    /// note: also possible here: `,`
    /// in struct_item
    /// ```
    ///
    /// A position a reader still has to go and look up is half a diagnostic.
    /// This costs a backward scan for one newline, on the path where the parse
    /// has already failed.
    ///
    /// `source` is the input as text or as bytes. Text renders as it always
    /// has. Bytes that are not UTF-8 - a byte grammar's input (ADR 25 D5) -
    /// count lines in `\n` bytes and show the line lossily, so a bad byte
    /// appears as `U+FFFD` under the caret instead of breaking the rendering.
    pub fn render<T: AsRef<[u8]> + ?Sized>(&self, source: &T) -> String {
        if self.undiagnosed {
            return self.headline();
        }
        match Source::of(source.as_ref(), self.offset) {
            Source::Text(text) => self.render_text(text),
            Source::Lossy { line, at, shown } => {
                let column = shown[..at].chars().count() + 1;
                let mut s = format!("{} at line {}, column {}", self.headline(), line, column);
                s.push('\n');
                s.push_str(&crate::span::caret_line(&shown, line, at, 1));
                self.push_notes(&mut s);
                s
            }
        }
    }

    /// [`render`](Self::render) for an error that carries its own line - an
    /// error of `parse_<rule>_reader`, whose input is gone by the time the
    /// error is read (ADR 27). Without an excerpt, the message and the
    /// notes.
    ///
    /// An error of a stream that counted no lines
    /// ([`ParseContext::positions`](crate::ParseContext::positions)
    /// [`Offsets`](Positions::Offsets), its [`Excerpt::line`] 0) renders as
    /// [`render_excerpt_offsets`](Self::render_excerpt_offsets) does: a line
    /// number it does not know is never printed.
    pub fn render_excerpt(&self) -> String {
        let line = self.excerpt.as_ref().map_or(0, |x| x.line);
        self.render_carried(self.excerpt.as_ref(), (line > 0).then_some(line))
    }

    /// [`render`](Self::render) without the line number, for a caller that
    /// asked for offsets ([`Positions::Offsets`]): `at byte N, column C`,
    /// `N` the byte offset of the error from the start of `source`, and the
    /// line under it with a blank gutter. `source` is text or bytes, as for
    /// `render`; bytes that are not UTF-8 show the line lossily.
    ///
    /// It renders what [`render_excerpt_offsets`](Self::render_excerpt_offsets)
    /// renders for the same error of a stream.
    pub fn render_offsets<T: AsRef<[u8]> + ?Sized>(&self, source: &T) -> String {
        if self.undiagnosed {
            return self.headline();
        }
        let bytes = source.as_ref();
        let x = crate::rt::reader::Lines {
            bytes,
            dropped: 0,
            lines: 0,
            line_start: 0,
        }
        .excerpt(self.offset.min(bytes.len()));
        self.render_carried(x.as_ref(), None)
    }

    /// [`render_excerpt`](Self::render_excerpt) without the line number,
    /// whether or not the stream counted it: `at byte N, column C`, and the
    /// line as much as the stream still held, with a blank gutter.
    pub fn render_excerpt_offsets(&self) -> String {
        self.render_carried(self.excerpt.as_ref(), None)
    }

    /// The message, then - for a diagnosed error with an excerpt - its
    /// position (`at line L` with `line`, `at byte N` without) and the line
    /// with a caret under what was found, then the notes.
    fn render_carried(&self, excerpt: Option<&Excerpt>, line: Option<usize>) -> String {
        let mut s = self.headline();
        if self.undiagnosed {
            return s;
        }
        if let Some(x) = excerpt {
            let (place, gutter) = match line {
                Some(l) => (format!("line {l}"), format!("{l:>4} | ")),
                None => (format!("byte {}", self.offset), "     | ".to_string()),
            };
            s.push_str(&format!(" at {place}, column {}\n", x.column));
            let width = match &self.found {
                Some(f) if x.text[x.at..].starts_with(f.as_str()) => f.chars().count(),
                _ => 1,
            };
            let (text, at) = if x.truncated {
                (format!("…{}", x.text), x.at + '…'.len_utf8())
            } else {
                (x.text.clone(), x.at)
            };
            s.push_str(&crate::span::caret_line_after(&text, &gutter, at, width));
        }
        self.push_notes(&mut s);
        s
    }

    /// [`render`](Self::render) or [`render_offsets`](Self::render_offsets),
    /// as `positions` says: the context's
    /// [`positions`](crate::ParseContext::positions) renders an error in
    /// memory as the parse asked.
    pub fn render_as<T: AsRef<[u8]> + ?Sized>(&self, source: &T, positions: Positions) -> String {
        match positions {
            Positions::Lines => self.render(source),
            Positions::Offsets => self.render_offsets(source),
        }
    }

    /// [`render_excerpt`](Self::render_excerpt) or
    /// [`render_excerpt_offsets`](Self::render_excerpt_offsets), as
    /// `positions` says. An error that carries no line number renders with
    /// its offset either way.
    pub fn render_excerpt_as(&self, positions: Positions) -> String {
        match positions {
            Positions::Lines => self.render_excerpt(),
            Positions::Offsets => self.render_excerpt_offsets(),
        }
    }

    fn render_text(&self, source: &str) -> String {
        let (line, column) = self.line_column(source);
        let mut s = format!("{} at line {}, column {}", self.headline(), line, column);
        s.push('\n');
        s.push_str(&crate::span::caret(
            source,
            self.offset,
            self.caret_width(source),
        ));
        self.push_notes(&mut s);
        s
    }

    /// What follows the excerpt: the alternatives, then the rule stack.
    fn push_notes(&self, s: &mut String) {
        let also = self.also_possible();
        if !also.is_empty() {
            s.push_str(&format!("\nnote: also possible here: {}", also.join(", ")));
        }
        for r in &self.rule_stack {
            s.push_str("\nin ");
            s.push_str(r);
        }
    }
}

/// The input an error is rendered against: text as it is, or - for bytes
/// that are not UTF-8 - the line the offset is on, lossily.
enum Source<'s> {
    Text(&'s str),
    Lossy {
        /// 1-based, counted in `\n` bytes.
        line: usize,
        /// Where the offset is in `shown`, on a character boundary.
        at: usize,
        /// The whole line, without its line ending.
        shown: std::borrow::Cow<'s, str>,
    },
}

impl<'s> Source<'s> {
    fn of(bytes: &'s [u8], offset: usize) -> Self {
        if let Ok(text) = std::str::from_utf8(bytes) {
            return Source::Text(text);
        }
        let offset = offset.min(bytes.len());
        let start = bytes[..offset]
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(0, |i| i + 1);
        let end = bytes[offset..]
            .iter()
            .position(|&b| b == b'\n')
            .map_or(bytes.len(), |i| offset + i);
        let line = bytes[..start].iter().filter(|&&b| b == b'\n').count() + 1;
        let mut text = &bytes[start..end];
        if let [rest @ .., b'\r'] = text {
            text = rest;
        }
        let before = String::from_utf8_lossy(&bytes[start..offset.min(start + text.len())]);
        let shown = String::from_utf8_lossy(text);
        // A prefix shown lossily is the line's lossy prefix, except where it
        // cuts a character the whole line holds; then the caret goes to the
        // start of that character.
        let mut at = before.len().min(shown.len());
        while !shown.is_char_boundary(at) {
            at -= 1;
        }
        Source::Lossy { line, at, shown }
    }
}

/// The next word (letters, digits, `_`) or the next character; `None` at the
/// end of input, where there is nothing to show.
///
/// At most 64 bytes are looked at, decoded lossily: `rest` is a byte slice
/// that can end inside a character or hold invalid UTF-8, and an error
/// message should still show *something* rather than fail itself.
pub(crate) fn next_word(rest: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(&rest[..rest.len().min(64)]);
    let first = text.chars().next()?;
    if first.is_alphanumeric() || first == '_' {
        Some(
            text.chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect(),
        )
    } else if first == '\n' {
        Some("newline".to_string())
    } else {
        Some(first.to_string())
    }
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.headline())?;
        for r in &self.rule_stack {
            write!(f, "\nin {r}")?;
        }
        Ok(())
    }
}

impl std::error::Error for ParseError {}

impl<I: Stream + Location + AsBStr> ParserError<I> for ParseError {
    type Inner = Self;

    fn from_input(input: &I) -> Self {
        Self::from_stream(input)
    }

    /// `alt` passes the errors of its branches through here - this is the
    /// error selection for every alternative in the generated code.
    fn or(self, other: Self) -> Self {
        // Two alternatives that backtracked.
        self.undecided().merge(other.undecided())
    }

    fn into_inner(self) -> Result<Self::Inner, Self> {
        Ok(self)
    }
}

impl<I: Stream + Location + AsBStr> AddContext<I, StrContext> for ParseError {
    fn add_context(
        mut self,
        _input: &I,
        _start: &<I as Stream>::Checkpoint,
        ctx: StrContext,
    ) -> Self {
        match ctx {
            StrContext::Label(name) => self.push_rule(name),
            StrContext::Expected(what) => self = self.add_expected(what.to_string()),
            _ => {}
        }
        self
    }
}

impl<I: Stream + Location + AsBStr, E: fmt::Display> FromExternalError<I, E> for ParseError {
    fn from_external_error(input: &I, e: E) -> Self {
        Self::from_stream(input).with_message(e.to_string())
    }
}

/// What the runtime helpers need from an error type.
///
/// The generated parsers are generic over their error type, like winnow's
/// `Parser<I, O, E>`. Two types fill it: [`ParseError`] does the work - it is
/// the diagnostics engine of ADR 15 - and winnow's [`EmptyError`] does
/// nothing and costs nothing, which is the fast pass of ADR 17. Every method
/// here is a hook the runtime calls on the error path; the fast pass has no
/// error path worth the name, so its hooks are empty.
pub trait Diagnostics: Sized {
    /// Whether the context keeps the live rule stack and the furthest
    /// recorded error for this type. `false` skips both.
    const RECORDING: bool;

    /// Whether a rule that reaches itself counts its levels against the
    /// limit of the parse ([`Nested`]). `false`, a constant, for every parse
    /// without one: nothing of the count is compiled into it.
    const COUNTS: bool = false;

    /// `fail("…")` at the current position: a verbatim message that beats
    /// every other error at the same position - but not one that got further.
    fn fail<I: Stream + Location + AsBStr>(input: &I, message: &'static str) -> Self;

    /// The failed attempt at the `index`-th element of a repetition
    /// (1-based): `in item 3`.
    fn item(self, index: usize) -> Self;

    /// A labelled alternative (`# "…"`) that failed at `start`, its own
    /// position: the label is the expectation instead of the internal
    /// message. If it got further, its own message is the more informative
    /// one and stays.
    fn labelled(self, start: usize, label: &'static str) -> Self;

    /// A builtin that failed at `start` without an expectation gets one
    /// (`identifier`, `integer literal`) - winnow's own primitives only
    /// report the position.
    fn expected(self, start: usize, what: &'static str) -> Self;

    /// Remembers an error that a successful backtrack (`x?`, `x*`) is about
    /// to discard - see [`crate::ParseContext::record`]. `start` is where the
    /// discarded attempt began, which decides whether it was an optional
    /// continuation or an element that had already committed.
    fn record<S>(&self, ctx: &mut crate::ParseContext<S>, start: usize);

    /// Marks this error as one a lookahead produced - see
    /// [`crate::rt::lookahead`]. It still fails the alternative around it; it
    /// is only never *recorded*.
    fn in_lookahead(self) -> Self;

    /// [`record`](Self::record) for an alternative of a rule that lost, kept
    /// **only if it had begun**.
    ///
    /// `alt` throws away what the alternatives before the winning one found,
    /// and where a *shorter* alternative succeeds that can be the only error
    /// at the position the input actually goes wrong. An alternative that
    /// failed where it started has already told the `alt` above it everything
    /// it knows, and recording those would bury the message in every
    /// expectation of every branch not taken.
    fn record_if_begun<S>(&self, ctx: &mut crate::ParseContext<S>, start: usize);

    /// [`record`](Self::record) of an error nobody needs afterwards, so it is
    /// not copied.
    #[doc(hidden)]
    #[inline]
    fn keep<S>(self, ctx: &mut crate::ParseContext<S>, start: usize) {
        self.record(ctx, start);
    }

    /// This error with its positions counted from `at` instead of the start
    /// of the input - see [`crate::rt::stream::diagnosed_item`].
    #[doc(hidden)]
    fn counted_from(self, _at: usize) -> Self {
        self
    }

    /// The error of a hand-written parser plugged into a grammar. Those
    /// return [`ParseError`] whatever the grammar's error type is.
    fn from_parse_error(e: ParseError) -> Self;

    /// This error as a [`ParseError`], when it carries one. `None` for the
    /// fast pass's empty type, which has nothing to give.
    ///
    /// Used where an error is *kept* rather than reported - `recover(…)`
    /// swallows one and records it in the context, and only the diagnosing
    /// pass has anything to record.
    fn into_parse_error(self) -> Option<ParseError>;

    /// An error from outside the parser - a `FromStr` that refused, say.
    /// Winnow's own `FromExternalError` cannot be required of `E` here
    /// without naming every foreign error type in the bound, so the hook
    /// lives on this trait instead.
    fn external<I: Stream + Location + AsBStr, X: fmt::Display>(input: &I, e: X) -> Self;

    /// An action's refusal of what its alternative matched, for the action to
    /// return as an `ErrMode::Cut`: the parse ends with it, and no failure
    /// recorded before it competes, however far it got (ADR 15, contract
    /// point 15).
    ///
    /// Returned as an `ErrMode::Backtrack` it ranks as
    /// [`external`](Self::external) does: the next alternative is tried, and
    /// what it finds must be able to win.
    fn refusal<I: Stream + Location + AsBStr, X: fmt::Display>(input: &I, e: X) -> Self {
        Self::external(input, e)
    }

    /// `byte`, at the current position, is not UTF-8 where a byte grammar
    /// makes text (ADR 25 D5). Returned as a cut; it outranks everything at
    /// its position.
    fn invalid_utf8<I: Stream + Location + AsBStr>(input: &I, byte: u8) -> Self {
        Self::external(
            input,
            format_args!(
                "invalid UTF-8 at byte {}: 0x{byte:02x}",
                input.current_token_start()
            ),
        )
    }
}

impl Diagnostics for ParseError {
    const RECORDING: bool = true;

    fn fail<I: Stream + Location + AsBStr>(input: &I, message: &'static str) -> Self {
        Self::from_stream(input)
            .with_message(message)
            .with_priority(PRIO_STRUCTURAL)
    }

    fn item(mut self, index: usize) -> Self {
        self.push_rule(&format!("item {index}"));
        self
    }

    fn labelled(mut self, start: usize, label: &'static str) -> Self {
        if self.offset == start {
            self.expected = vec![label.to_string()];
            self.message = None;
            self.rule_stack.clear();
            self.priority = self.priority.max(PRIO_LABELED);
        }
        self
    }

    fn expected(self, start: usize, what: &'static str) -> Self {
        if self.offset == start && self.expected.is_empty() && self.message.is_none() {
            self.add_expected(what)
        } else {
            self
        }
    }

    fn in_lookahead(mut self) -> Self {
        self.lookahead = true;
        self
    }

    fn record<S>(&self, ctx: &mut crate::ParseContext<S>, start: usize) {
        ctx.record(self, start);
    }

    fn keep<S>(self, ctx: &mut crate::ParseContext<S>, start: usize) {
        ctx.keep(self, start);
    }

    fn record_if_begun<S>(&self, ctx: &mut crate::ParseContext<S>, start: usize) {
        if ctx.began(start, self.offset) {
            ctx.record(self, start);
        }
    }

    fn counted_from(mut self, at: usize) -> Self {
        // Left alone where nothing was diagnosed: a write allocates.
        if at > 0 && !self.is_undiagnosed() {
            self.offset = self.offset.saturating_sub(at);
            self.begun_at = self.begun_at.map(|b| b.saturating_sub(at));
        }
        self
    }

    fn from_parse_error(e: ParseError) -> Self {
        e
    }

    fn into_parse_error(self) -> Option<ParseError> {
        Some(self)
    }

    fn external<I: Stream + Location + AsBStr, X: fmt::Display>(input: &I, e: X) -> Self {
        let mut e = Self::from_stream(input).with_message(e.to_string());
        e.matched = true;
        e
    }

    fn refusal<I: Stream + Location + AsBStr, X: fmt::Display>(input: &I, e: X) -> Self {
        Self::external(input, e).decided()
    }

    fn invalid_utf8<I: Stream + Location + AsBStr>(input: &I, byte: u8) -> Self {
        let mut e = Self::from_stream(input).with_priority(PRIO_STRUCTURAL);
        e.invalid_utf8 = Some(byte);
        e
    }
}

/// **The error type of a parse with a limit on how deep it nests**: `E`, and
/// the rules that reach themselves count their levels
/// ([`Diagnostics::COUNTS`], `rt::depth`). The rules are generic over their
/// error type, so a parse with a limit runs a copy of its own, and one
/// without runs what it ran before there was a count.
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Nested<E>(pub E);

impl<I: Stream, E: ParserError<I>> ParserError<I> for Nested<E> {
    type Inner = Self;

    #[inline(always)]
    fn from_input(input: &I) -> Self {
        Nested(E::from_input(input))
    }

    #[inline(always)]
    fn append(self, input: &I, start: &<I as Stream>::Checkpoint) -> Self {
        Nested(self.0.append(input, start))
    }

    #[inline(always)]
    fn or(self, other: Self) -> Self {
        Nested(self.0.or(other.0))
    }

    #[inline(always)]
    fn into_inner(self) -> Result<Self::Inner, Self> {
        Ok(self)
    }
}

impl<I: Stream, C, E: AddContext<I, C>> AddContext<I, C> for Nested<E> {
    #[inline(always)]
    fn add_context(self, input: &I, start: &<I as Stream>::Checkpoint, context: C) -> Self {
        Nested(self.0.add_context(input, start, context))
    }
}

impl<I, X, E: FromExternalError<I, X>> FromExternalError<I, X> for Nested<E> {
    #[inline(always)]
    fn from_external_error(input: &I, e: X) -> Self {
        Nested(E::from_external_error(input, e))
    }
}

impl<E: fmt::Display> fmt::Display for Nested<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl<E: Diagnostics> Diagnostics for Nested<E> {
    const RECORDING: bool = E::RECORDING;
    const COUNTS: bool = true;

    fn fail<I: Stream + Location + AsBStr>(input: &I, message: &'static str) -> Self {
        Nested(E::fail(input, message))
    }

    fn item(self, index: usize) -> Self {
        Nested(self.0.item(index))
    }

    fn labelled(self, start: usize, label: &'static str) -> Self {
        Nested(self.0.labelled(start, label))
    }

    fn expected(self, start: usize, what: &'static str) -> Self {
        Nested(self.0.expected(start, what))
    }

    fn record<S>(&self, ctx: &mut crate::ParseContext<S>, start: usize) {
        self.0.record(ctx, start);
    }

    fn in_lookahead(self) -> Self {
        Nested(self.0.in_lookahead())
    }

    fn record_if_begun<S>(&self, ctx: &mut crate::ParseContext<S>, start: usize) {
        self.0.record_if_begun(ctx, start);
    }

    fn keep<S>(self, ctx: &mut crate::ParseContext<S>, start: usize) {
        self.0.keep(ctx, start);
    }

    fn counted_from(self, at: usize) -> Self {
        Nested(self.0.counted_from(at))
    }

    fn from_parse_error(e: ParseError) -> Self {
        Nested(E::from_parse_error(e))
    }

    fn into_parse_error(self) -> Option<ParseError> {
        self.0.into_parse_error()
    }

    fn external<I: Stream + Location + AsBStr, X: fmt::Display>(input: &I, e: X) -> Self {
        Nested(E::external(input, e))
    }

    fn refusal<I: Stream + Location + AsBStr, X: fmt::Display>(input: &I, e: X) -> Self {
        Nested(E::refusal(input, e))
    }

    fn invalid_utf8<I: Stream + Location + AsBStr>(input: &I, byte: u8) -> Self {
        Nested(E::invalid_utf8(input, byte))
    }
}

impl Diagnostics for EmptyError {
    const RECORDING: bool = false;

    fn fail<I: Stream + Location + AsBStr>(_input: &I, _message: &'static str) -> Self {
        EmptyError
    }

    fn item(self, _index: usize) -> Self {
        self
    }

    fn labelled(self, _start: usize, _label: &'static str) -> Self {
        self
    }

    fn expected(self, _start: usize, _what: &'static str) -> Self {
        self
    }

    fn in_lookahead(self) -> Self {
        self
    }

    fn record<S>(&self, _ctx: &mut crate::ParseContext<S>, _start: usize) {}

    fn record_if_begun<S>(&self, _ctx: &mut crate::ParseContext<S>, _start: usize) {}

    fn from_parse_error(_e: ParseError) -> Self {
        EmptyError
    }

    fn into_parse_error(self) -> Option<ParseError> {
        None
    }

    fn external<I: Stream + Location + AsBStr, X: fmt::Display>(_input: &I, _e: X) -> Self {
        EmptyError
    }
}
