//! The runtime of `winnow-grammar`: what the parsers `grammar!` generates
//! call, and the types they return. Use it through `winnow-grammar`, which
//! re-exports all of it beside the macro; depend on this crate alone where
//! the macro is not wanted (Nikaia's `nikaia-std`).

// src/lib.rs

// The crate's own unit tests use `grammar!`, whose code names the crate.
#[cfg(test)]
extern crate self as winnow_grammar;

// The crate's own unit tests generate parsers with the macro.
#[cfg(test)]
pub use winnow_grammar_macros::grammar;

// Re-export winnow so generated code has access to it
pub use winnow;

/// The error type of the generated parsers and the selection between errors.
pub mod ascii;
pub mod collect;
pub mod error;
#[doc(hidden)]
pub mod intern_cache;
pub mod interner;
pub mod interner_trait;
/// Runtime helpers for the generated code.
pub mod rt;
pub mod span;
pub mod state;
pub mod test_result;
pub mod testing;

#[doc(hidden)]
pub use error::Nested;
pub use error::{
    Diagnostics, Excerpt, ParseError, Positions, PRIO_AGGREGATED, PRIO_LABELED, PRIO_NORMAL,
    PRIO_STRUCTURAL,
};

pub use collect::Collect;
pub use interner::{InternerContext, Symbol};
pub use interner_trait::{Interner, InternerOf};
pub use state::StateOf;

/// When and how a failing parse produces its diagnostics.
///
/// Every generated entry point - `parse_<rule>()` and, per piece,
/// `parse_<rule>_pieces()` - first runs a **fast pass** with a zero-sized
/// error type: no expectations, no positions, no rule stacks are built while
/// it runs. Only when it fails is the input parsed a second time, in
/// **diagnose mode**: the full engine of ADR 15, and its error is the one
/// reported. On a `par_fold` rule the second pass starts at the item the
/// first one stopped in, not at the beginning. ADR 17 has the reasoning.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Diagnose {
    /// Fast pass; on failure restore `user_state` from a clone taken before
    /// the pass, then replay in diagnose mode. An action that mutated the
    /// state during the fast pass runs again, on the restored state - once,
    /// as seen from the outside.
    #[default]
    Replay,
    /// Fast pass; on failure replay on the same, already mutated context.
    /// Saves the clone; an action that mutates `user_state` runs twice.
    ReplayInPlace,
    /// Fast pass only. A failure is just a failure: no second pass, no
    /// position, no message - the error is [`ParseError::undiagnosed`]. For
    /// a caller that needs the verdict, not the reason.
    Off,
    /// No fast pass: diagnose straight away. What every parse did before
    /// ADR 17, and the reference a test compares the replay against.
    Eager,
}

/// Where the fold in the body of a `par_fold` rule stopped, and where its
/// item numbering starts.
///
/// The fold writes `seen` and `at` on the way out; the replay of a failed
/// fast pass skips to `at` and numbers its items from `base` - see
/// [`crate::rt::entry_framed`]. Two words written per failure, nothing per
/// item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FoldProgress {
    /// Items before this input: a replay of a tail numbers from here.
    pub base: usize,
    /// Items the fold accepted before it stopped.
    pub seen: usize,
    /// Byte offset of the item the fold stopped in.
    pub at: usize,
}

/// The shared context that is passed as state to the parser.
///
/// It contains the thread-safe string interner and a placeholder for any user-defined state.
#[derive(Debug, Clone)]
pub struct ParseContext<S = ()> {
    /// A thread-safe, shared string interner.
    pub interner: InternerContext,
    /// A lookup cache in front of the interner, private to this context and
    /// therefore to this parse - and, under a `par_fold`, to this piece. It
    /// holds no authority: a miss goes to the interner, which decides.
    ///
    /// An implementation detail that has to be visible because callers build
    /// this struct with a literal; `..Default::default()` fills it and nothing
    /// else should touch it.
    #[doc(hidden)]
    pub intern_cache: intern_cache::InternCache,
    /// A placeholder for user-defined state.
    pub user_state: S,
    /// The furthest failure position that a successful backtrack (`x?`, `x*`)
    /// discarded. Compared against the returned error at the end - see
    /// [`crate::rt::finish`].
    pub furthest: Option<ParseError>,
    /// What was recorded before a cut `p => q` whose scope is still running:
    /// once `q` fails, the failure is the error, and nothing recorded before
    /// the cut competes with it. A scope that succeeds merges its entries
    /// back into `furthest` - see [`crate::rt::cut_begin`]. One entry per
    /// open cut, `None` where nothing had been recorded.
    #[doc(hidden)]
    pub cut_stash: Vec<Option<ParseError>>,
    /// Whose the cut failure under way is, where a `recover(…)` around it has
    /// to know (`rt::recover_recording`).
    #[doc(hidden)]
    pub cut_by: rt::CutBy,
    /// The **live** rule stack: the rules currently running, outermost first.
    /// An error that is passed out collects its rules itself on the way back;
    /// an error that is *recorded* along the way never gets there - it
    /// receives the outer rules from here.
    pub rules: Vec<&'static str>,
    /// When a failing parse is diagnosed - see [`Diagnose`].
    pub diagnose: Diagnose,
    /// What the position of an error says (ADR-grammar-variants-v1): its
    /// line and column ([`Positions::Lines`], the default), or its byte
    /// offset from the start of the input and its column
    /// ([`Positions::Offsets`]). A `#[stream]` reader on this context counts
    /// the lines in the bytes it drops only for `Lines`: `Offsets` saves a
    /// pass over every byte, and its error renders with
    /// [`ParseError::render_excerpt_offsets`] (or [`ParseError::render_as`]
    /// and [`ParseError::render_excerpt_as`] with the same value). The
    /// match, the items and the failures are the same either way.
    pub positions: Positions,
    /// How often `recover(…)` swallowed a failure and skipped to its
    /// synchronisation point. Counted in both passes, so it is there after a
    /// parse that succeeded - which a parse with recoveries does.
    pub recoveries: usize,
    /// What those recoveries swallowed, when the diagnosing engine was the one
    /// running. The fast pass has no error to keep (its error type is
    /// zero-sized), so this is empty after a parse that only ran it: the count
    /// above says *that* something was recovered, `Diagnose::Eager` says
    /// *what*.
    pub recovered: Vec<ParseError>,
    /// Where the fold of a `par_fold` rule stopped - see [`FoldProgress`].
    pub fold: FoldProgress,
    /// Set while the **implicit** whitespace skip runs - the one the code
    /// generator puts between the tokens of a syntactic rule, never a `WS` a
    /// grammar calls itself. What it records is marked trivia and ranks below
    /// what the grammar was looking for. See [`crate::rt::skip_trivia`].
    #[doc(hidden)]
    pub in_trivia: bool,
    /// Set while a `peek(…)` or `not(…)` runs. What fails inside a lookahead
    /// is not recorded: the lookahead asks whether something is there and an
    /// alternative whose answer is no simply does not apply, so its failure is
    /// not an expectation of the grammar at that position. See
    /// [`crate::rt::lookahead`].
    #[doc(hidden)]
    pub in_lookahead: bool,
    /// Where the last chain of implicit whitespace skips started and ended.
    ///
    /// Only [`record`](Self::record) reads it, and only to answer one
    /// question: did the attempt it is recording *begin*? A syntactic rule
    /// skips trivia before its first element, so an attempt that failed one
    /// blank past where it started has consumed nothing of its own - and the
    /// offsets alone cannot tell that apart from an element that read three
    /// tokens and then failed. Written only when the error type records at
    /// all, so the fast pass does not pay for it.
    #[doc(hidden)]
    pub last_trivia: (usize, usize),
    /// The last implicit whitespace skip that succeeded: which skip it was,
    /// where it began and where it ended, as addresses into the input. See
    /// [`crate::rt::skip_trivia`].
    ///
    /// What the skip consumes from a position depends on the input alone, so
    /// a skip that starts where this one started ends where it ended, and one
    /// that starts where it ended consumes nothing - the loop stopped there
    /// because nothing more matched. A PEG tries alternatives one after the
    /// other and each of them skips before its first element, so the same
    /// position is skipped many times over: measured on Nikaia's own
    /// grammar, 148 000 skips for 7 KB of source.
    ///
    /// Not running a skip again also means not running its actions again. A
    /// trivia rule that writes user state already has to write the same thing
    /// however often it runs - backtracking runs it again and again at the
    /// same position - so skipping a repeat changes nothing for one that
    /// does; the diagnosing pass, which may start from a restored user state,
    /// starts without a memo.
    #[doc(hidden)]
    pub trivia_memo: (usize, usize, usize),
    /// Whether an error made now will be read: `true` while the diagnosing
    /// engine runs, `false` in the fast pass. The generated code sets it
    /// around each call of a hand-written parser, which reads it through
    /// [`ParseError::from_input`] and so builds an error only when one is
    /// wanted. `true` outside a parse, where nothing has said otherwise.
    pub diagnosing: bool,
    /// Set when the parse may have depended on where its input ends: a
    /// parser stopped, or failed, within the grammar's lookahead of the end
    /// (ADR 27 §3). Only grammars with a `#[stream]` rule write it; the
    /// stream driver reads it to tell a result that more input could have
    /// changed from one it could not.
    #[doc(hidden)]
    pub touched: bool,
    /// Where the input of this parse begins in the whole input: `0`, except
    /// for a block of a stream, whose spans are moved by it (ADR 27 §3).
    #[doc(hidden)]
    pub origin: usize,
    /// How much input was left where the furthest failure of the parse was
    /// - a parser failed where it began, or where it got to. `usize::MAX`
    /// before one. Written next to `touched` and only where it is; the
    /// stream driver reads it per item, to know which items an error further
    /// on has to be diagnosed with (ADR 27 §3).
    #[doc(hidden)]
    pub reach: usize,
    /// Set while a `parse_<rule>_*_each` runs (ADR 28): an action's emit then
    /// goes through `_state` ([`Act`]) to the step's typed sink, and an emit
    /// that reaches the context itself is a mistake of the code that bound
    /// `_state` ([`ParseContext::emit`] panics). Set and cleared by the
    /// generated code and the stream driver only.
    #[doc(hidden)]
    pub emitting: bool,
    /// What a step of a grammar that may drop bytes (`until(t; keep: n)`,
    /// ADR 31) needs, and what an error made for the closure of a
    /// `recover(…)` does: set by the stream driver of such a grammar, and
    /// where the first such error is made, so that every other context stays
    /// as small as it was - it is moved per parse.
    #[doc(hidden)]
    pub drops: Option<Box<StepDrops>>,
}

/// What a step of a grammar that may drop bytes needs (ADR 31), and one that
/// makes errors of its own: [`ParseContext::drops`].
#[doc(hidden)]
#[derive(Debug, Clone)]
pub struct StepDrops {
    /// Whether an `until(t; keep: n)` may ask the stream to drop the rest of
    /// a long field unread: set by the stream driver for a step over a
    /// buffer that can drop, in a window that is not the last.
    pub can_skip: bool,
    /// What that `until` asked for: drop up to the next of these bytes.
    /// Taken by the stream driver when the step ends.
    pub skip: Option<&'static rt::stream::Skip>,
    /// A drop inside the input of this step: the bytes from `hole.0` on
    /// (counted from the step's start) lie `hole.1` bytes further on in the
    /// whole input. `(usize::MAX, 0)` without one.
    pub hole: (usize, usize),
    /// This is a stream, and says where a step's window lies (`place`)
    /// before an error is made in it (`rt::recover_with`).
    pub places: bool,
    /// Where the window of this step lies among the lines of the input.
    pub place: Option<rt::Place>,
    /// A step failed for want of `place`: it is parsed again with it.
    pub place_wanted: bool,
    /// How deep a parse with a limit may nest, how deep it is now, and
    /// whether it went past (`rt::depth`).
    pub depth: rt::depth::Levels,
}

impl Default for StepDrops {
    fn default() -> Self {
        Self {
            can_skip: false,
            skip: None,
            hole: (usize::MAX, 0),
            places: false,
            place: None,
            place_wanted: false,
            depth: rt::depth::Levels::default(),
        }
    }
}

impl<S: Default> Default for ParseContext<S> {
    fn default() -> Self {
        Self {
            interner: InternerContext::new(),
            intern_cache: intern_cache::InternCache::new(),
            user_state: S::default(),
            furthest: None,
            cut_stash: Vec::new(),
            cut_by: rt::CutBy::Unnoted,
            rules: Vec::new(),
            diagnose: Diagnose::default(),
            positions: Positions::Lines,
            recoveries: 0,
            recovered: Vec::new(),
            fold: FoldProgress::default(),
            in_trivia: false,
            in_lookahead: false,
            last_trivia: (usize::MAX, usize::MAX),
            trivia_memo: rt::TRIVIA_UNSEEN,
            diagnosing: true,
            touched: false,
            origin: 0,
            reach: usize::MAX,
            emitting: false,
            drops: None,
        }
    }
}

impl<S> ParseContext<S> {
    /// Where position `x` of this step's input lies in the whole input:
    /// moved by `origin`, and past a drop by its length (ADR 31).
    #[doc(hidden)]
    #[inline]
    pub fn pos(&self, x: usize) -> usize {
        self.origin
            + x
            + match &self.drops {
                Some(d) if x >= d.hole.0 => d.hole.1,
                _ => 0,
            }
    }

    /// A context around a user state, with a fresh interner and the default
    /// diagnostics settings.
    ///
    /// [`Default`] cannot serve here: it requires `S: Default`, which a state
    /// that carries a pre-sized table or a handle need not be. Naming every
    /// field requires nothing of `S` - see ADR 20.
    pub fn with_state(user_state: S) -> Self {
        Self {
            interner: InternerContext::new(),
            intern_cache: intern_cache::InternCache::new(),
            user_state,
            furthest: None,
            cut_stash: Vec::new(),
            cut_by: rt::CutBy::Unnoted,
            rules: Vec::new(),
            diagnose: Diagnose::default(),
            positions: Positions::Lines,
            recoveries: 0,
            recovered: Vec::new(),
            fold: FoldProgress::default(),
            in_trivia: false,
            in_lookahead: false,
            last_trivia: (usize::MAX, usize::MAX),
            trivia_memo: rt::TRIVIA_UNSEEN,
            diagnosing: true,
            touched: false,
            origin: 0,
            reach: usize::MAX,
            emitting: false,
            drops: None,
        }
    }

    /// The same context, its errors saying `positions`
    /// ([`ParseContext::positions`]).
    pub fn with_positions(self, positions: Positions) -> Self {
        Self { positions, ..self }
    }

    /// [`with_state`](Self::with_state) with an interner the caller already
    /// has - the shape ADR 14 asks for when one interner outlives the parse,
    /// and what the pieces of a `par_fold` share.
    pub fn with_state_and_interner(user_state: S, interner: InternerContext) -> Self {
        Self {
            interner,
            ..Self::with_state(user_state)
        }
    }

    /// Takes ownership of the fields that belong to *one* parse, so that a
    /// context can be used for a second.
    ///
    /// The interner and the user state are the caller's and outlive the
    /// parse, which is what ADR 14 built this struct for. `furthest`,
    /// `rules` and `fold` are the diagnostics engine's working space and
    /// belong to the parse that is starting. Nothing reset them, so
    /// `fold.base` (which numbers a `par_fold`'s items, and is advanced when
    /// one fails) carried into the next parse and numbered its items from
    /// the previous total.
    ///
    /// Called by [`rt::entry`] and
    /// [`rt::entry_framed`], which is where a parse
    /// begins. Nesting one inside the other would reset the outer one's
    /// state, and does not happen: [`rt::finish`] fails a
    /// parse with input left over, so an entry point called inside another
    /// parse already fails.
    pub fn begin_parse(&mut self) {
        self.furthest = None;
        self.cut_stash.clear();
        self.rules.clear();
        self.fold = FoldProgress::default();
        self.recoveries = 0;
        self.recovered.clear();
        self.intern_cache.rebind(&self.interner);
        // Positions in another input mean nothing in this one.
        self.trivia_memo = rt::TRIVIA_UNSEEN;
    }

    /// An emit that reaches no `each`: `false`, and the value is dropped.
    ///
    /// An action calls `_state.emit(value)` (ADR 28). In a grammar with a
    /// `#[stream(each)]` rule `_state` is an [`Act`], whose `emit` hands the
    /// value to the step's sink, typed by the items of `each` with their
    /// lifetime; there this method is not reached. Everywhere else - a
    /// grammar without `each`, a parse that is not an `_each` - an emit goes
    /// nowhere and says so.
    ///
    /// # Panics
    ///
    /// While a `parse_<rule>_*_each` runs: an emit that reaches the context
    /// itself (`Ctx::cx_mut(&mut input.state).emit(v)`) would be lost, so
    /// the code that bound `_state` that way is told. Bind it as the
    /// generated code does: `let _state = &mut ::winnow_grammar::Act(&mut input.state);`.
    pub fn emit<T>(&mut self, value: T) -> bool {
        assert!(
            !self.emitting,
            "emit through the context itself while an `_each` parse runs: the value would be \
             lost; bind `_state` as `&mut ::winnow_grammar::Act(&mut input.state)` (ADR 28)"
        );
        drop(value);
        false
    }

    /// A shelve that keeps nothing: the text back, `Err(text)` (ADR 30).
    ///
    /// An action calls `_state.shelve(text)` to keep text it made beside
    /// the input and view it. In a grammar with a `#[stream(each)]` rule
    /// `_state` is an [`Act`], whose `shelve` reaches the step's shelf in an
    /// `_each` parse; there this method is not reached. Everywhere else -
    /// a grammar without `each`, an input in memory whose items may outlive
    /// the parse - nothing keeps the text as long as an item may view it.
    pub fn shelve<'w>(&mut self, text: String) -> Result<&'w str, String> {
        Err(text)
    }

    /// Records what a `recover(…)` swallowed: always the count, and the error
    /// itself when the diagnosing engine produced one.
    pub fn record_recovery(&mut self, error: Option<ParseError>) {
        self.recoveries += 1;
        if let Some(e) = error {
            self.recovered.push(e);
        }
    }

    /// Size the interning cache for a parse that will see about `keys`
    /// distinct strings.
    ///
    /// The default is 512 slots, and it is sized for a compiler's identifier
    /// stream: a few words are hot, the table is direct-mapped, and a displaced
    /// entry is simply interned again. An aggregation over data is the other
    /// shape. 1BRC has 413 distinct station names, so displacement is the
    /// *common* case and every miss falls through to a shard lock and a hash -
    /// measured at 617 instructions per row against 514 for a plain
    /// fast-hashed map, which is the cache costing more than it saves.
    ///
    /// How many distinct keys a parse will see is the caller's knowledge, not
    /// the library's, which is why this is a method and not a heuristic. The
    /// table gets the next power of two at or above `2 * keys` - direct-mapped
    /// with no collision handling, half empty is what keeps most keys in a slot
    /// of their own - clamped to 64..=65 536 slots, 24 bytes each.
    ///
    /// ```
    /// # use winnow_grammar::ParseContext;
    /// let mut ctx = ParseContext::<()>::default();
    /// ctx.expect_distinct_keys(5_000);   // 16 384 slots, 384 KiB
    /// ```
    ///
    /// **When it is worth calling.** Measured with callgrind over
    /// `intern(until(";"))` on 100 000 rows, sized against unsized:
    ///
    /// | distinct keys | saved per row |
    /// | ---: | ---: |
    /// | 413 | 1 instruction |
    /// | 5 000 | 60 instructions |
    ///
    /// The default 512 slots already holds 1BRC's 413 stations without
    /// thrashing, so sizing for that parse buys nothing - and the measurement
    /// above, which rejected keying the aggregation by `Symbol` at all, was not
    /// an artefact of an unsized cache. The win starts where the key count
    /// passes the default by an order of magnitude.
    ///
    /// Call it before the parse: the table is emptied rather than rehashed,
    /// because a lost entry costs one interner call and rehashing would cost
    /// more than that for every entry nobody looks up again. A clone of the
    /// context keeps the size (and none of the entries), so a context sized
    /// once and handed to `parse_<rule>_pieces` sizes every piece.
    pub fn expect_distinct_keys(&mut self, keys: usize) {
        self.intern_cache.size_for(keys);
    }

    /// The symbol for `text`, through this context's cache.
    ///
    /// What `ident` and `intern(…)` call, and what an action should call
    /// instead of `_state.interner.intern_string(…)`: the interner is correct
    /// either way, this one is faster on the words a parse sees more than once
    /// (`src/intern_cache.rs`).
    #[inline]
    pub fn intern(&mut self, text: &str) -> Symbol {
        self.intern_cache.intern(&self.interner, text)
    }

    /// [`intern`](Self::intern) for bytes, in a grammar that declares
    /// `input bytes;` (ADR 25 D4): a hit in the lookup cache is a text the
    /// interner holds, so it is not checked again; a miss is checked once
    /// and interned. `Err` holds the offset of the first byte that is not
    /// UTF-8.
    pub fn intern_bytes(&mut self, bytes: &[u8]) -> Result<Symbol, usize> {
        if let Some(sym) = self.intern_cache.lookup_bytes(&self.interner, bytes) {
            return Ok(sym);
        }
        let text = std::str::from_utf8(bytes).map_err(|e| e.valid_up_to())?;
        Ok(self.intern(text))
    }

    /// Records a discarded error - following the same ranking as
    /// [`ParseError::merge`].
    pub fn record(&mut self, e: &ParseError, start: usize) {
        // A lookahead demands nothing - see `rt::lookahead`.
        if self.in_lookahead || e.lookahead {
            return;
        }
        self.keep(e.clone(), start);
    }

    /// [`record`](Self::record), given the error itself.
    #[doc(hidden)]
    pub fn keep(&mut self, e: ParseError, start: usize) {
        if self.in_lookahead || e.lookahead {
            return;
        }
        let mut e = e.undecided();
        // Optional, but only where the attempt failed at `start` - the
        // position it would have begun at. The callers are `opt_recording` and
        // a repetition that has met its minimum, so the *attempt* was
        // optional; what it found once it began is not. `fn f() { let x = 1`
        // at end of input is the case: the `}` is missing, the item that would
        // have supplied it began and did not finish, and reporting the
        // continuations of a complete expression instead of the brace is the
        // wrong half of what the parser knows.
        //
        // An attempt that failed exactly where it started took nothing back
        // with it, which is the ordinary "another element could have gone
        // here" - see `ParseError::merge`.
        //
        // One whose pattern matched and was refused for what it says began
        // too, though its error is at its start: a number too large.
        e.optional = !e.matched && !self.began(start, e.offset);
        // Only a requirement is ranked by it, and only against another
        // requirement - see `ParseError::begun_at`.
        if !e.optional {
            e.begun_at = Some(e.begun_at.map_or(start, |b| b.min(start)));
        }
        e.trivia = self.in_trivia;
        for r in self.rules.iter().rev() {
            e.push_rule(r);
        }
        self.furthest = Some(match self.furthest.take() {
            Some(f) => f.merge(e),
            None => e,
        });
    }

    /// Did an attempt that started at `start` and failed at `offset` get
    /// anywhere?
    ///
    /// A syntactic rule skips trivia before its first element, so "failed where
    /// it started" means "failed no further than the end of that skip".
    /// Without that correction `xs:item* "."` over `1 2 x` calls the item
    /// *begun* - it failed at `x`, one blank past where it was tried - and the
    /// `.` that would fix the input loses to it.
    pub fn began(&self, start: usize, offset: usize) -> bool {
        let from = if self.last_trivia.0 == start {
            self.last_trivia.1
        } else {
            start
        };
        offset > from
    }

    /// The better of the returned error and the recorded one, the records
    /// a cut set aside included: the parse backtracked, so no cut decided it.
    pub fn best(&self, e: ParseError) -> ParseError {
        let e = self
            .cut_stash
            .iter()
            .flatten()
            .fold(e, |e, f| f.clone().merge(e));
        self.best_after_cut(e)
    }

    /// The better of a cut error and what was recorded after the cut: the
    /// records from before it (`cut_stash`) do not compete - the cut said
    /// the parse is in this branch, and `q` failing in it is the error.
    pub fn best_after_cut(&self, e: ParseError) -> ParseError {
        match &self.furthest {
            Some(f) => f.clone().merge(e),
            None => e,
        }
    }
}

/// A context a parse can run on: the [`ParseContext`] itself, held by the
/// input, or `&mut ParseContext`, lent to it by whoever holds it.
///
/// The rules of a grammar with a `#[stream]` rule are generic over it: the
/// parse in memory holds its context ([`ParseInput`]), and a reader or slice
/// entry lends its own to each step it runs once - a prefix, a suffix, the
/// end - instead of moving it into the step's input and back. An extern rule
/// such a grammar calls takes the context type as a parameter too, and
/// reaches the context with [`cx`](Ctx::cx) / [`cx_mut`](Ctx::cx_mut):
///
/// ```
/// use winnow_grammar::{Ctx, ParseError, ParseInputOf};
///
/// /// How many rules are running where it is called.
/// fn depth<C: Ctx>(i: &mut ParseInputOf<'_, C>) -> Result<usize, ParseError> {
///     Ok(i.state.cx().rules.len())
/// }
/// ```
///
/// Grammars without a `#[stream]` rule keep their rules on [`ParseInput`].
pub trait Ctx: std::fmt::Debug {
    /// The user state of the context.
    type State: Clone + std::fmt::Debug;
    /// The context.
    fn cx(&self) -> &ParseContext<Self::State>;
    /// The context, to change.
    fn cx_mut(&mut self) -> &mut ParseContext<Self::State>;
}

impl<S: Clone + std::fmt::Debug> Ctx for ParseContext<S> {
    type State = S;
    #[inline(always)]
    fn cx(&self) -> &ParseContext<S> {
        self
    }
    #[inline(always)]
    fn cx_mut(&mut self) -> &mut ParseContext<S> {
        self
    }
}

impl<C: Ctx + ?Sized> Ctx for &mut C {
    type State = C::State;
    #[inline(always)]
    fn cx(&self) -> &ParseContext<C::State> {
        (**self).cx()
    }
    #[inline(always)]
    fn cx_mut(&mut self) -> &mut ParseContext<C::State> {
        (**self).cx_mut()
    }
}

/// **Where an action's emit goes** (ADR 28): a context that takes values of
/// type `T` for the `each` of the parse that runs. Every context takes every
/// type and drops it (`false`), but [`Emitting`], the context of a step of
/// an `_each` parse, which takes the items of `each` - with the lifetime of
/// the input they view, so an emitted item borrows its buffer for the turn
/// as an item does, with no count and no copy.
///
/// The generated rules of a grammar with a `#[stream(each)]` rule are bound
/// by it, `__WgC: Emits<Item<'a>>`; an action emits through `_state`, an
/// [`Act`].
pub trait Emits<T> {
    /// Takes `value`; whether an `each` will see it.
    fn emit(&mut self, value: T) -> bool;
}

impl<S, T> Emits<T> for ParseContext<S> {
    #[inline(always)]
    fn emit(&mut self, value: T) -> bool {
        drop(value);
        false
    }
}

impl<C: Emits<T> + ?Sized, T> Emits<T> for &mut C {
    #[inline(always)]
    fn emit(&mut self, value: T) -> bool {
        (**self).emit(value)
    }
}

/// **Where an action's text goes to be viewed** (ADR 30): a context that
/// keeps text an action made beside the input its step reads, for as long
/// as the step's window - `'w` - and hands back a view of it, so that an
/// item the action emits or returns may view the text as it views the
/// input, with no copy.
///
/// The step of an `_each` parse does ([`Emitting`] with its shelf). Every
/// other context gives the text back (`Err`): an input in memory parsed by
/// `parse_<rule>`, whose items may outlive the parse - nothing here lives
/// that long -, a stream entry without `each`, and an action between two
/// steps, whose values view no window. An emit goes nowhere in all of
/// them but the last, so `shelve` fails exactly where `emit` would drop
/// the value, and an action between steps emits what owns its text.
///
/// The generated rules of a grammar with a `#[stream]` rule are bound by
/// it, `__WgC: Shelves<'a>`, where an action that names `shelve` lies at or
/// below them; an action shelves through `_state`, an [`Act`].
pub trait Shelves<'w> {
    /// Keeps `text` for `'w` and views it, or gives it back where this
    /// context keeps nothing.
    fn shelve(&mut self, text: String) -> Result<&'w str, String>;
}

impl<'w, S> Shelves<'w> for ParseContext<S> {
    #[inline(always)]
    fn shelve(&mut self, text: String) -> Result<&'w str, String> {
        Err(text)
    }
}

impl<'w, C: Shelves<'w> + ?Sized> Shelves<'w> for &mut C {
    #[inline(always)]
    fn shelve(&mut self, text: String) -> Result<&'w str, String> {
        (**self).shelve(text)
    }
}

/// No shelf: the steps of a grammar whose actions do not shelve, and the
/// actions between steps.
impl<'w> Shelves<'w> for () {
    #[inline(always)]
    fn shelve(&mut self, text: String) -> Result<&'w str, String> {
        Err(text)
    }
}

/// **What one attempt of a step emitted**, oldest first: handed to `each`
/// where the attempt is taken, dropped with it where it is not (ADR 28).
/// The first value is held in place, so a step that emits one allocates
/// nothing; the room for more comes from a [`Spare`] and goes back to it
/// ([`Sink::recycle`]), so a step that emits two or more allocates once per
/// parse, not once per attempt. An implementation detail, public because
/// the generated code reaches it.
#[doc(hidden)]
pub struct Sink<E> {
    first: Option<E>,
    more: Vec<E>,
}

impl<E> Sink<E> {
    /// Nothing held, and no room for more.
    #[inline(always)]
    pub const fn new() -> Self {
        Sink {
            first: None,
            more: Vec::new(),
        }
    }

    /// Nothing held, with the room `spare` kept for more.
    #[inline(always)]
    pub fn from_spare(spare: &mut Spare) -> Self {
        Sink {
            first: None,
            more: spare.take(),
        }
    }

    /// Holds `value` after what is held.
    #[inline(always)]
    pub fn push(&mut self, value: E) {
        if self.first.is_none() {
            self.first = Some(value);
        } else {
            self.more.push(value);
        }
    }

    /// How many values are held.
    pub fn len(&self) -> usize {
        usize::from(self.first.is_some()) + self.more.len()
    }

    /// Whether nothing is held.
    pub fn is_empty(&self) -> bool {
        self.first.is_none()
    }

    /// Hands out what is held, oldest first, keeping the room.
    #[inline]
    pub fn drain(&mut self) -> impl Iterator<Item = E> + '_ {
        self.first.take().into_iter().chain(self.more.drain(..))
    }

    /// Gives the room for more back to `spare`, for the next attempt; what
    /// is still held is dropped.
    #[inline]
    pub fn recycle(self, spare: &mut Spare) {
        spare.put(self.more);
    }
}

impl<E> Default for Sink<E> {
    fn default() -> Self {
        Sink::new()
    }
}

impl<E> IntoIterator for Sink<E> {
    type Item = E;
    type IntoIter = std::iter::Chain<std::option::IntoIter<E>, std::vec::IntoIter<E>>;
    #[inline]
    fn into_iter(self) -> Self::IntoIter {
        self.first.into_iter().chain(self.more)
    }
}

/// **The room of an emptied `Vec`, kept for the next one**, whatever its
/// element type: what lets a [`Sink`] of items that view one window reuse
/// the allocation of a sink of the same items over an earlier window - the
/// same type but for a lifetime, which a `Vec` of its own cannot hold
/// across. Handed out again only for a type of the same size and alignment,
/// as `Vec::from_raw_parts` requires; for any other it hands out a new
/// `Vec` and keeps what it has. An implementation detail, public because
/// the generated code reaches it.
#[doc(hidden)]
pub struct Spare {
    ptr: std::ptr::NonNull<u8>,
    /// Elements of the room; 0 while there is none.
    cap: usize,
    size: usize,
    align: usize,
}

// SAFETY: a `Spare` holds an allocation and no value in it; the allocation
// is reached only through `&mut self`.
unsafe impl Send for Spare {}
// SAFETY: as for `Send`: nothing is reached through `&Spare`.
unsafe impl Sync for Spare {}

impl Spare {
    /// No room.
    pub const fn new() -> Self {
        Spare {
            ptr: std::ptr::NonNull::dangling(),
            cap: 0,
            size: 0,
            align: 1,
        }
    }

    /// An empty `Vec`, with the room kept where it fits `T`.
    #[inline]
    pub fn take<T>(&mut self) -> Vec<T> {
        if self.cap == 0
            || self.size != std::mem::size_of::<T>()
            || self.align != std::mem::align_of::<T>()
        {
            return Vec::new();
        }
        let cap = std::mem::replace(&mut self.cap, 0);
        // SAFETY: `ptr` was allocated by a `Vec` (`put`) of `cap` elements
        // of this size and alignment, which is what `from_raw_parts` needs
        // of `T`; the length is 0, so no element is read.
        unsafe { Vec::from_raw_parts(self.ptr.as_ptr().cast::<T>(), 0, cap) }
    }

    /// Keeps the room of `v`, emptied; a room kept before is freed.
    #[inline]
    pub fn put<T>(&mut self, mut v: Vec<T>) {
        if v.capacity() == 0 || std::mem::size_of::<T>() == 0 {
            return;
        }
        v.clear();
        self.free();
        let mut v = std::mem::ManuallyDrop::new(v);
        self.ptr = std::ptr::NonNull::new(v.as_mut_ptr().cast::<u8>())
            .expect("a Vec with room of a sized type has allocated");
        self.cap = v.capacity();
        self.size = std::mem::size_of::<T>();
        self.align = std::mem::align_of::<T>();
    }

    /// The bytes of the room.
    fn bytes(&self) -> usize {
        self.cap * self.size
    }

    fn free(&mut self) {
        if self.cap == 0 {
            return;
        }
        let cap = std::mem::replace(&mut self.cap, 0);
        // SAFETY: the layout a `Vec` of `cap` elements of this size and
        // alignment allocated with (`Layout::array`), from the global
        // allocator `Vec` uses.
        unsafe {
            let layout = std::alloc::Layout::from_size_align_unchecked(self.size * cap, self.align);
            std::alloc::dealloc(self.ptr.as_ptr(), layout);
        }
    }
}

impl Default for Spare {
    fn default() -> Self {
        Spare::new()
    }
}

std::thread_local! {
    /// The room the last parse on this thread left in its [`Spare`], for
    /// the next parse.
    static KEPT: std::cell::Cell<Spare> = const { std::cell::Cell::new(Spare::new()) };
    /// Whether a parse on this thread has ended with room in its sinks. It
    /// holds nothing to drop, so reading it registers no destructor.
    static PARSED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

impl Spare {
    /// The most bytes of room a thread keeps from one parse to the next.
    ///
    /// Growing a sink afresh costs a few instructions an item, which tells
    /// only in a small parse: in a large one, parsing the items costs far
    /// more. So a room larger than this is freed at the end of its parse
    /// rather than held by the thread until the thread ends. It stays below
    /// the size from which glibc's `malloc` maps memory of its own
    /// (128 KiB), where a fresh room costs more than a reused one.
    pub const KEEP_MAX: usize = 64 * 1024;

    /// The room the last parse on this thread kept, for a parse to start
    /// with; it goes back when the parse ends ([`KeptSpare`]). So a sink of
    /// two or more items allocates once per thread, not once per parse.
    /// The first parse's room is freed, not kept: the thread's keep holds a room to
    /// drop, so its first use registers a destructor for the thread, which
    /// a program that parses once would pay for nothing.
    ///
    /// A room of more than [`Spare::KEEP_MAX`] bytes is freed too, not kept.
    #[inline]
    pub fn kept() -> KeptSpare {
        if !PARSED.try_with(std::cell::Cell::get).unwrap_or(false) {
            return KeptSpare(Spare::new());
        }
        KeptSpare(KEPT.try_with(std::cell::Cell::take).unwrap_or_default())
    }
}

/// **A [`Spare`] on loan from the thread's keep for one parse**: it
/// dereferences to the `Spare`, and dropped it puts the room back, keeping
/// the larger room where a parse inside another put one back first. An
/// implementation detail, public because the generated code reaches it.
#[doc(hidden)]
pub struct KeptSpare(Spare);

impl std::ops::Deref for KeptSpare {
    type Target = Spare;
    #[inline(always)]
    fn deref(&self) -> &Spare {
        &self.0
    }
}

impl std::ops::DerefMut for KeptSpare {
    #[inline(always)]
    fn deref_mut(&mut self) -> &mut Spare {
        &mut self.0
    }
}

impl Drop for KeptSpare {
    #[inline]
    fn drop(&mut self) {
        // A large room is freed with it (see `Spare::KEEP_MAX`).
        if self.0.cap == 0 || self.0.bytes() > Spare::KEEP_MAX {
            return;
        }
        // The first parse's room is freed with it (see `Spare::kept`).
        if !PARSED
            .try_with(|parsed| parsed.replace(true))
            .unwrap_or(false)
        {
            return;
        }
        let room = std::mem::take(&mut self.0);
        // At a thread's end the keep may be gone; the room is freed then.
        let _ = KEPT.try_with(|kept| {
            let other = kept.take();
            // The smaller room is freed here.
            kept.set(if other.bytes() > room.bytes() {
                other
            } else {
                room
            });
        });
    }
}

impl Drop for Spare {
    fn drop(&mut self) {
        self.free();
    }
}

impl std::fmt::Debug for Spare {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Spare").field("cap", &self.cap).finish()
    }
}

/// **The context of a step of an `_each` parse**: the stream's context `cx`
/// and the step's [`Sink`] of items `E` (ADR 28), and where its actions
/// shelve the text they make, `shelf` (ADR 30): the step's shelf in a
/// grammar whose actions shelve, `()` otherwise and between steps. The
/// generated step wraps its input's context in it for the call of its rule
/// ([`rt::stream::emitting`]); `E` is the item type with the lifetime of the
/// step's window. An implementation detail, public because the generated
/// code reaches it.
#[doc(hidden)]
pub struct Emitting<C, E, H = ()> {
    pub cx: C,
    pub sink: Sink<E>,
    pub shelf: H,
}

impl<C: Ctx, E, H> Ctx for Emitting<C, E, H> {
    type State = C::State;
    #[inline(always)]
    fn cx(&self) -> &ParseContext<C::State> {
        self.cx.cx()
    }
    #[inline(always)]
    fn cx_mut(&mut self) -> &mut ParseContext<C::State> {
        self.cx.cx_mut()
    }
}

impl<C, E, H> Emits<E> for Emitting<C, E, H> {
    #[inline(always)]
    fn emit(&mut self, value: E) -> bool {
        self.sink.push(value);
        true
    }
}

impl<'w, C, E, H: Shelves<'w>> Shelves<'w> for Emitting<C, E, H> {
    #[inline(always)]
    fn shelve(&mut self, text: String) -> Result<&'w str, String> {
        self.shelf.shelve(text)
    }
}

impl<C: std::fmt::Debug, E, H> std::fmt::Debug for Emitting<C, E, H> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Emitting")
            .field("cx", &self.cx)
            .field("emitted", &self.sink.len())
            .finish()
    }
}

/// **`_state` in an action of a grammar with a `#[stream(each)]` rule**: the
/// input's context, read and changed as a [`ParseContext`] through `Deref`,
/// whose [`emit`](Act::emit) reaches the step's sink where the context is an
/// [`Emitting`] (ADR 28). Any other grammar binds `_state` to the
/// `&mut ParseContext` itself.
pub struct Act<'x, C: ?Sized>(pub &'x mut C);

impl<C: Ctx + ?Sized> std::ops::Deref for Act<'_, C> {
    type Target = ParseContext<C::State>;
    #[inline(always)]
    fn deref(&self) -> &ParseContext<C::State> {
        self.0.cx()
    }
}

impl<C: Ctx + ?Sized> std::ops::DerefMut for Act<'_, C> {
    #[inline(always)]
    fn deref_mut(&mut self) -> &mut ParseContext<C::State> {
        self.0.cx_mut()
    }
}

impl<C: Ctx + ?Sized> Act<'_, C> {
    /// Hands `value` to the `each` of the `#[stream(each)]` entry point that
    /// is running, beside the items of its fold (ADR 28). Any action may
    /// call it - the stream rule's, a rule of its path, the item's or a rule
    /// the item calls - as `_state.emit(value)`.
    ///
    /// `T` is the type of the fold's items, with their lifetimes: an emitted
    /// item may view the input as an item does, and lives as long - one
    /// turn of a reader, the parse of an input in memory. A value emitted
    /// while an attempt runs is held until that attempt is taken - an item
    /// when the fold takes it, before the item itself; a step before or
    /// after the fold when it matched; an action when it returned - and
    /// dropped with an attempt the stream driver throws away (parsed again
    /// with more input, or by the diagnosing pass), so `each` sees it once.
    /// Like a write to the user state, an emit in a branch that loses
    /// *inside* an item has still happened.
    ///
    /// Returns whether an `each` will see the value: `false`, and the value
    /// is dropped, in every parse but a `parse_<rule>_*_each`, so a grammar
    /// that emits parses as before through its other entry points. A value
    /// of another type than the items does not compile.
    #[inline(always)]
    pub fn emit<T>(&mut self, value: T) -> bool
    where
        C: Emits<T>,
    {
        self.0.emit(value)
    }
}

impl<C: Ctx + ?Sized> Act<'_, C> {
    /// Keeps `text`, which the action made, beside the input its step
    /// reads, and views it with the input's lifetime: an item built from
    /// the view - emitted, or the rule's value - views it as it views the
    /// input, and nothing is copied (ADR 30). Called as
    /// `_state.shelve(text)`, by any action of a step.
    ///
    /// How long the text lives is how long the items may:
    ///
    /// * `parse_<rule>_reader_each_held`: beside the pool buffer the step
    ///   reads, freed with it. An item kept with `hold.keep` keeps it with
    ///   the one count it takes on that buffer - on this thread or, sent,
    ///   on another;
    /// * `parse_<rule>_reader_each`: for the turn, freed at the next read;
    /// * `parse_<rule>_slice_each` and `parse_<rule>_str_each`: for the
    ///   parse.
    ///
    /// A text is put once and never moved, so every view of it stays valid
    /// while later ones are put. An attempt the stream parses again - with
    /// more input, or to diagnose it - shelves again; what the first put
    /// stays until the store is freed.
    ///
    /// Everywhere else the text comes back, `Err(text)`: in every parse but
    /// an `_each` one - where an emit goes nowhere too - and in an action
    /// between two steps, whose values view no window.
    #[inline(always)]
    pub fn shelve<'w>(&mut self, text: String) -> Result<&'w str, String>
    where
        C: Shelves<'w>,
    {
        self.0.shelve(text)
    }
}

impl<C: Ctx + ?Sized> std::fmt::Debug for Act<'_, C> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

/// The input stream type used by all parsers generated by the `grammar!` macro.
///
/// It combines the input string slice with the shared `ParseContext`, which
/// it holds. [`ParseInputOf`] is the same input over any [`Ctx`].
pub type ParseInput<'a, S = ()> = ParseInputOf<'a, ParseContext<S>>;

/// The input of the generated rules: the text with a context `C` that is a
/// [`Ctx`] - the held [`ParseContext`] ([`ParseInput`]) or a borrowed one.
pub type ParseInputOf<'a, C> =
    ::winnow::stream::Stateful<::winnow::stream::LocatingSlice<&'a str>, C>;

/// The input stream of a grammar that declares `input bytes;` (ADR 25): the
/// same context as [`ParseInput`], over bytes nobody has checked as UTF-8.
pub type ParseBytes<'a, S = ()> = ParseBytesOf<'a, ParseContext<S>>;

/// [`ParseBytes`] over any [`Ctx`], as [`ParseInputOf`] is for text.
pub type ParseBytesOf<'a, C> =
    ::winnow::stream::Stateful<::winnow::stream::LocatingSlice<&'a [u8]>, C>;

pub mod types {
    use proc_macro2::TokenStream;
    use quote::ToTokens;
    use std::fmt;
    use std::hash::{Hash, Hasher};

    pub use proc_macro2::Span;

    /// Constructs a value from parsed data and the position where it was found.
    ///
    /// Implemented by the attribute macro [`with_span`](winnow_grammar_macros::with_span).
    /// Formerly obtained from `grammar-kit`; moved here during the move out of
    /// the syn-grammar monorepo so that `winnow-grammar` no longer needs a
    /// dependency on the syn-side runtime.
    pub trait WithSpan<ParsedData> {
        /// Builds `Self` from `parsed_data` and the byte range `span`.
        fn with_span(parsed_data: ParsedData, span: std::ops::Range<usize>) -> Self;
    }

    /// A generic wrapper that attaches a source span to a value.
    #[derive(Clone, Copy)]
    pub struct SpannedValue<T> {
        pub value: T,
        pub span: Span,
    }

    impl<T> SpannedValue<T> {
        pub fn new(value: T, span: Span) -> Self {
            Self { value, span }
        }
    }

    impl<T: PartialEq> PartialEq for SpannedValue<T> {
        fn eq(&self, other: &Self) -> bool {
            self.value == other.value
        }
    }

    impl<T: Eq> Eq for SpannedValue<T> {}

    impl<T: Hash> Hash for SpannedValue<T> {
        fn hash<H: Hasher>(&self, state: &mut H) {
            self.value.hash(state);
        }
    }

    impl<T: fmt::Display> fmt::Display for SpannedValue<T> {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            self.value.fmt(f)
        }
    }

    impl<T: fmt::Debug> fmt::Debug for SpannedValue<T> {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.debug_struct("SpannedValue")
                .field("value", &self.value)
                .field("span", &self.span)
                .finish()
        }
    }

    impl<T: ToTokens> ToTokens for SpannedValue<T>
    where
        T: ToTokens,
    {
        fn to_tokens(&self, tokens: &mut TokenStream) {
            self.value.to_tokens(tokens);
        }
    }
}

pub use types::{SpannedValue, WithSpan};
