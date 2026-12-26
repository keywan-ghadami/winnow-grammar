//! `#[stream]`: a rule whose input may be read from a `Read` in bounded
//! memory, one item of a `fold` at a time. The decision record is
//! `docs/adr/adr27-streaming-input.md` §3.
//!
//! A stream rule reaches one `fold(ITEM, init, step)` through a **path**: the
//! rule itself holds the fold, or holds one call of a rule that does, and so
//! on. Every rule on the path has one alternative, so nothing is open around
//! the fold when its items are handed out, and the parser can stop between
//! two items, drop the input it has read, and go on with the next block.
//!
//! What crosses such a stop must not borrow the input: the values a rule on
//! the path bound before the call it continues in, and wants after it. The
//! code generator keeps them between blocks, so their types must be known -
//! a rule's declared return type, or a built-in whose type is fixed. This
//! module finds the path, checks it, and says what crosses where.

use crate::model::*;
use proc_macro2::{Span, TokenStream, TokenTree};
use quote::ToTokens;
use std::collections::{HashMap, HashSet};

/// The attribute that marks a stream rule.
pub const ATTR: &str = "stream";

/// What the stream check established, for the code generator.
#[derive(Debug, Clone, Default)]
pub struct Streams {
    /// Stream rules by name.
    pub paths: HashMap<String, StreamPath>,
    /// Whether the grammar has an `until(t; keep: n)`, so a stream may drop
    /// bytes and positions past a drop move (ADR 31). Without one, a span
    /// is only moved by the step's origin.
    pub drops: bool,
}

/// The rules from a stream rule down to the one that holds the fold.
#[derive(Debug, Clone)]
pub struct StreamPath {
    pub levels: Vec<Level>,
    /// `#[stream(each)]`: the rule also gets `parse_<rule>_reader_each`,
    /// which shows the caller every item as it is taken.
    pub each: bool,
    /// `#[stream(async)]`: the rule also gets `parse_<rule>_reader_async`
    /// (and `parse_<rule>_reader_each_async` with `each`), whose futures are
    /// `Send` when what they hold is; the rule's stream path then needs its
    /// arguments, and the fold's, to be `Send`.
    pub asynch: bool,
}

/// One rule of a path.
#[derive(Debug, Clone)]
pub struct Level {
    pub rule: String,
    /// The index, in the rule's one alternative, of the element the path
    /// continues in: the call of the next rule, or, in the last rule, the
    /// fold.
    pub at: usize,
    /// Values bound before `at` and used after it, with their types.
    pub carried: Vec<(syn::Ident, syn::Type)>,
    /// Values bound after `at` and used by the action, with their types.
    pub returned: Vec<(syn::Ident, syn::Type)>,
}

impl Streams {
    pub fn any(&self) -> bool {
        !self.paths.is_empty()
    }
}

/// `None` for a rule that is not a stream rule; `Some((each, asynch))` for
/// one: `each` being whether `#[stream(each)]` asks for the reader that shows
/// every item, `asynch` whether `#[stream(async)]` asks for the readers over
/// an `AsyncRefill`. The two may be given together, `#[stream(each, async)]`.
fn is_stream(rule: &Rule) -> syn::Result<Option<(bool, bool)>> {
    for a in &rule.attrs {
        if a.path().is_ident(ATTR) {
            let wrong = || {
                syn::Error::new_spanned(
                    a,
                    "`#[stream]` takes no arguments but `each` and `async`: the path to the fold \
                     is found, not named; `#[stream(each)]` adds `parse_<rule>_reader_each`, \
                     `#[stream(async)]` adds `parse_<rule>_reader_async`",
                )
            };
            return match &a.meta {
                syn::Meta::Path(_) => Ok(Some((false, false))),
                syn::Meta::List(l) => {
                    let (mut each, mut asynch) = (false, false);
                    let mut comma = false;
                    for (i, t) in l.tokens.clone().into_iter().enumerate() {
                        match t {
                            TokenTree::Punct(p) if i % 2 == 1 && p.as_char() == ',' => comma = true,
                            TokenTree::Ident(w) if i % 2 == 0 && w == "each" && !each => {
                                (each, comma) = (true, false)
                            }
                            TokenTree::Ident(w) if i % 2 == 0 && w == "async" && !asynch => {
                                (asynch, comma) = (true, false)
                            }
                            _ => return Err(wrong()),
                        }
                    }
                    if comma || !(each || asynch) {
                        return Err(wrong());
                    }
                    Ok(Some((each, asynch)))
                }
                _ => Err(wrong()),
            };
        }
    }
    Ok(None)
}

/// Finds and checks the path of every `#[stream]` rule.
pub fn check(grammar: &GrammarDefinition, frames: &crate::frame::Frames) -> syn::Result<Streams> {
    let rules: HashMap<String, &Rule> = grammar
        .rules
        .iter()
        .map(|r| (r.name.to_string(), r))
        .collect();
    let mut streams = Streams::default();
    for rule in &grammar.rules {
        let Some((each, asynch)) = is_stream(rule)? else {
            continue;
        };
        let name = rule.name.to_string();
        if frames.par_folds.contains_key(&name) || frames.frames.contains_key(&name) {
            return Err(syn::Error::new(
                rule.name.span(),
                format!(
                    "rule `{name}` is a frame or a `par_fold`, which `parse_{name}_reader` already \
                     reads from a stream by its frames (ADR 27 §1); `#[stream]` is for a grammar \
                     whose items are not cut at a boundary"
                ),
            ));
        }
        let mut levels = Vec::new();
        let mut seen = HashSet::new();
        let mut current: &Rule = rule;
        loop {
            if !seen.insert(current.name.to_string()) {
                return Err(err(
                    current.name.span(),
                    &name,
                    format!("the path returns to rule `{}`", current.name),
                ));
            }
            let (at, last) = step(current, &rules, &name)?;
            levels.push(Level {
                rule: current.name.to_string(),
                at,
                carried: Vec::new(),
                returned: Vec::new(),
            });
            match last {
                Some(next) => current = next,
                None => break,
            }
        }
        for level in &mut levels {
            let r = rules[&level.rule];
            let (carried, returned) = crossings(r, level.at, &rules, grammar, &name)?;
            level.carried = carried;
            level.returned = returned;
        }
        streams.paths.insert(
            name,
            StreamPath {
                levels,
                each,
                asynch,
            },
        );
    }
    if !streams.paths.is_empty() {
        streams.drops = keeps_are_cut(grammar)?;
    }
    Ok(streams)
}

/// In a grammar with a stream rule, no failure may backtrack to before an
/// `until(t; keep: n)` once it has run and parse on from there (ADR 31): the
/// stream may drop the rest of the field as it reads it, and a parse that
/// went back would read the field without those bytes - another alternative
/// would yield a wrong value where the parse in memory yields the whole
/// field. Whether a field is long enough to be dropped depends on the input;
/// the check does not, so the grammar is refused where any input could go
/// back.
///
/// A failure is a cut error or a backtrack. A cut error is caught by
/// `recover` alone, which skips from where its body began: no `keep:` stands
/// in one, nor in a rule one reaches. Elsewhere it ends the parse. A backtrack goes
/// out through sequences, groups of one alternative and rules of one
/// variant - out of a rule to its calls - until a combinator catches it and
/// parses on from where it began: an alternative with one after it, `?`,
/// `*`, `+`, a `fold`'s item, `peek`, `not`, `recover`'s body. One that
/// began before the `until` reads the field again. Only a repetition whose
/// item the `until` ends is fine: a failure in a later item goes back to
/// that item's start. A backtrack that nothing catches ends the parse.
///
/// So the failures after an `until(t; keep: n)` are: those in the rest of
/// its sequence, which a cut `=>` before it or right after it makes cut
/// errors, and those after its sequence's end, which go where a failure
/// after the enclosing pattern goes - out to every call of its rule.
///
/// Returns whether the grammar has an `until(t; keep: n)`.
fn keeps_are_cut(grammar: &GrammarDefinition) -> syn::Result<bool> {
    let mut walk = KeepWalk::default();
    for rule in &grammar.rules {
        walk.rule = rule.name.to_string();
        let n = rule.variants.len();
        for (i, v) in rule.variants.iter().enumerate() {
            // A variant with one after it is an alternative that catches.
            let fail = if i + 1 < n {
                Goes::BACK
            } else {
                Goes::RULE_FAIL
            };
            walk.seq(&v.pattern, Goes::RULE_AFTER, fail, true);
        }
    }
    let defined: HashSet<String> = grammar.rules.iter().map(|r| r.name.to_string()).collect();
    // Which rules a failure after a call of them goes back into
    // (`after`), and which ones a failure of them does (`fail`), with the
    // call where that begins: the least sets closed over the calls.
    let mut after: HashMap<String, Span> = HashMap::new();
    let mut fail: HashMap<String, Span> = HashMap::new();
    let mut changed = true;
    while changed {
        changed = false;
        for c in walk.calls.iter().filter(|c| defined.contains(&c.callee)) {
            if !after.contains_key(&c.callee) {
                if let Some(root) = c.after.back(&c.caller, c.span, &after, &fail) {
                    after.insert(c.callee.clone(), root);
                    changed = true;
                }
            }
            if !fail.contains_key(&c.callee) {
                if let Some(root) = c.fail.back(&c.caller, c.span, &after, &fail) {
                    fail.insert(c.callee.clone(), root);
                    changed = true;
                }
            }
        }
    }
    // The rules the body of a `recover` reaches: a cut failure in one of them
    // goes back too.
    let mut recovered: HashSet<&str> = HashSet::new();
    let mut changed = true;
    while changed {
        changed = false;
        for c in walk.calls.iter().filter(|c| defined.contains(&c.callee)) {
            if c.recovers || recovered.contains(c.caller.as_str()) {
                changed |= recovered.insert(&c.callee);
            }
        }
    }
    let mut errors: Option<syn::Error> = None;
    for k in &walk.keeps {
        let e = if k.after.has(Goes::BACK) || k.recovers || recovered.contains(k.rule.as_str()) {
            syn::Error::new(k.span, KEEP_NOT_CUT)
        } else if let Some(call) = k.after.back(&k.rule, k.span, &after, &fail) {
            let mut e = syn::Error::new(
                call,
                format!(
                    "a failure after this call can backtrack into rule `{}`, whose \
                     `until(t; keep: n)` the stream may have dropped bytes of, and parse on: put \
                     a cut `=>` before the call in its alternative or right after it, outside \
                     any `?`, `*`, `+` or alternative it could fail back to (ADR 31)",
                    k.rule
                ),
            );
            e.combine(syn::Error::new(
                k.span,
                format!(
                    "this `until(t; keep: n)` is the end of rule `{}`, and a cut in a rule does \
                     not reach past the rule's end",
                    k.rule
                ),
            ));
            e
        } else {
            continue;
        };
        match &mut errors {
            Some(all) => all.combine(e),
            None => errors = Some(e),
        }
    }
    match errors {
        Some(e) => Err(e),
        None => Ok(!walk.keeps.is_empty()),
    }
}

const KEEP_NOT_CUT: &str = "in a grammar with a `#[stream]` rule, `until(t; keep: n)` needs a cut \
     `=>` before it in its sequence or right after it, outside any `?`, `*`, `+` or alternative \
     it could fail back to, and not in `peek`, `not` or `recover`: the stream drops the rest of \
     a long field as it reads it, and a parse that backtracked to before the `until` would read \
     the field without those bytes (ADR 31)";

/// Where a backtrack goes ([`keeps_are_cut`]): a set of these, none for a
/// backtrack that ends the parse or a cut error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Goes(u8);

impl Goes {
    const NOWHERE: Goes = Goes(0);
    /// To a combinator that began before the pattern and parses on.
    const BACK: Goes = Goes(1);
    /// Where a failure after the end of the rule goes, at each of its
    /// calls.
    const RULE_AFTER: Goes = Goes(2);
    /// Where a failure of the rule goes, at each of its calls.
    const RULE_FAIL: Goes = Goes(4);

    fn or(self, other: Goes) -> Goes {
        Goes(self.0 | other.0)
    }

    fn has(self, g: Goes) -> bool {
        self.0 & g.0 != 0
    }

    /// Whether a backtrack that goes here, in `rule`, goes back over the
    /// pattern: the call where that begins - `here`, or one of `rule`'s.
    fn back(
        self,
        rule: &str,
        here: Span,
        after: &HashMap<String, Span>,
        fail: &HashMap<String, Span>,
    ) -> Option<Span> {
        if self.has(Goes::BACK) {
            return Some(here);
        }
        if self.has(Goes::RULE_AFTER) {
            if let Some(s) = after.get(rule) {
                return Some(*s);
            }
        }
        if self.has(Goes::RULE_FAIL) {
            if let Some(s) = fail.get(rule) {
                return Some(*s);
            }
        }
        None
    }
}

#[derive(Default)]
struct KeepWalk {
    /// The rule walked.
    rule: String,
    /// Within the body of a `recover`.
    recovers: bool,
    keeps: Vec<Keep>,
    calls: Vec<Call>,
}

/// An `until(t; keep: n)`, and where a failure after it goes.
struct Keep {
    rule: String,
    after: Goes,
    recovers: bool,
    span: Span,
}

/// A call of a rule: where a failure after it goes, and one of it.
struct Call {
    caller: String,
    callee: String,
    after: Goes,
    fail: Goes,
    recovers: bool,
    span: Span,
}

impl KeepWalk {
    /// A sequence: `after` is where a failure after its end goes, `fail`
    /// where a backtrack in it goes. `variant` marks a rule's alternative,
    /// whose first call of the rule itself is its left recursion, a loop.
    fn seq(&mut self, seq: &[ModelPattern], after: Goes, fail: Goes, variant: bool) {
        let mut covered = false;
        for (i, p) in seq.iter().enumerate() {
            if let ModelPattern::Cut(_) = p {
                covered = true;
                continue;
            }
            // Behind a cut, a backtrack of this pattern, and of what follows
            // it in the sequence, is a cut error; so is what follows a cut
            // right after it.
            let own = if covered { Goes::NOWHERE } else { fail };
            let rest = if covered
                || i + 1 == seq.len()
                || matches!(seq.get(i + 1), Some(ModelPattern::Cut(_)))
            {
                Goes::NOWHERE
            } else {
                fail
            };
            if variant && i == 0 {
                if let ModelPattern::RuleCall { rule_path, .. } = p {
                    if rule_path.is_ident(&self.rule) {
                        continue;
                    }
                }
            }
            self.one(p, after.or(rest), own);
        }
    }

    /// A pattern: `after` is where a failure after it goes, `fail` where a
    /// backtrack of it goes.
    fn one(&mut self, p: &ModelPattern, after: Goes, fail: Goes) {
        const BACK: Goes = Goes::BACK;
        match p {
            ModelPattern::Until { pattern, limit, .. } => {
                if let Some(l) = limit {
                    if l.kind == crate::parser::UntilKind::Keep {
                        self.keeps.push(Keep {
                            rule: self.rule.clone(),
                            after,
                            recovers: self.recovers,
                            span: l.name.span(),
                        });
                    }
                }
                // The terminator is tried at each position.
                self.one(pattern, BACK, BACK);
            }
            ModelPattern::Group { alts, .. } => {
                // An alternative with one after it catches; the last one's
                // backtrack is the group's.
                let n = alts.len();
                for (i, (alt, _, _)) in alts.iter().enumerate() {
                    let fail = if i + 1 < n { BACK } else { fail };
                    self.seq(alt, after, fail, false);
                }
            }
            ModelPattern::Bracketed(v, _)
            | ModelPattern::Braced(v, _)
            | ModelPattern::Parenthesized(v, _) => self.seq(v, after, fail, false),
            ModelPattern::SpanBinding(q, _, _)
            | ModelPattern::LexicalScope(q, _)
            | ModelPattern::SpacedScope(q, _) => self.one(q, after, fail),
            // An item that fails goes back to its own start, after the items
            // before it, and the repetition parses on.
            ModelPattern::Optional(q, _)
            | ModelPattern::Repeat(q, _)
            | ModelPattern::Plus(q, _)
            | ModelPattern::Count { pattern: q, .. } => self.one(q, after, BACK),
            // Too few items fail the whole repetition, from its start.
            ModelPattern::Bounded {
                pattern: q,
                min,
                dynamic,
                ..
            } => {
                let after = if *min > 1 || dynamic.is_some() {
                    after.or(fail)
                } else {
                    after
                };
                self.one(q, after, BACK);
            }
            ModelPattern::Fold {
                pattern,
                sep,
                min,
                computed,
                ..
            } => {
                let item = if *min > 1 || computed.is_some() {
                    after.or(fail)
                } else {
                    after
                };
                self.one(pattern, item, BACK);
                // A separator whose next item fails is gone back over.
                if let Some(s) = sep {
                    self.one(s, BACK, BACK);
                }
            }
            // A lookahead goes back when it matches, too.
            ModelPattern::Peek(q, _, _) | ModelPattern::Not(q, _) => self.one(q, BACK, BACK),
            ModelPattern::Recover { body, sync, .. } => {
                let outer = std::mem::replace(&mut self.recovers, true);
                self.one(body, after, BACK);
                self.recovers = outer;
                // The sync is looked for at each position.
                self.one(sync, BACK, BACK);
            }
            ModelPattern::RuleCall {
                rule_path, args, ..
            } => {
                // `text(p)` and `bytes(p)` are `p`, its value the input it
                // matched; what a rule does with a pattern it is passed is
                // not known here.
                let through =
                    (rule_path.is_ident("text") || rule_path.is_ident("bytes")) && args.len() == 1;
                for a in args {
                    if let Some(q) = a.pattern() {
                        if through {
                            self.one(q, after, fail);
                        } else {
                            self.one(q, BACK, BACK);
                        }
                    }
                }
                if let Some(name) = rule_path.get_ident() {
                    use syn::spanned::Spanned;
                    self.calls.push(Call {
                        caller: self.rule.clone(),
                        callee: name.to_string(),
                        after,
                        fail,
                        recovers: self.recovers,
                        span: rule_path.span(),
                    });
                }
            }
            ModelPattern::Cut(_)
            | ModelPattern::Lit { .. }
            | ModelPattern::Fail { .. }
            | ModelPattern::Guard { .. } => {}
        }
    }
}

fn err(span: Span, stream: &str, what: String) -> syn::Error {
    syn::Error::new(
        span,
        format!("{what}; the stream rule `{stream}` passes through it (ADR 27 §3)"),
    )
}

/// Checks one rule of the path and finds where it continues: the index of
/// the element, and the next rule, `None` when the element is the fold.
fn step<'g>(
    rule: &'g Rule,
    rules: &HashMap<String, &'g Rule>,
    stream: &str,
) -> syn::Result<(usize, Option<&'g Rule>)> {
    let name = &rule.name;
    let fail = |what: String| Err(err(name.span(), stream, what));
    if rule.variants.len() != 1 {
        return fail(format!(
            "rule `{name}` has {} alternatives, and a rule on a stream's path has one: an item \
             handed out cannot be taken back by an alternative that loses",
            rule.variants.len()
        ));
    }
    if !rule.generics.params.is_empty() {
        return fail(format!("rule `{name}` is generic"));
    }
    if rule.params.iter().any(|p| !is_value(p)) {
        return fail(format!(
            "rule `{name}` takes a parser and is inlined where it is called"
        ));
    }
    let v = &rule.variants[0];
    if v.with_span || rule.label.is_some() || v.label.is_some() {
        return fail(format!(
            "rule `{name}` takes a span or a label over its whole body, which a stream does not \
             keep"
        ));
    }
    let mut found: Vec<(usize, Option<&'g Rule>)> = Vec::new();
    for (i, p) in v.pattern.iter().enumerate() {
        match p {
            ModelPattern::Fold { merge: None, .. } => found.push((i, None)),
            ModelPattern::RuleCall { rule_path, .. } => {
                if let Some(next) = rule_path
                    .get_ident()
                    .and_then(|id| rules.get(&id.to_string()))
                {
                    if reaches_fold(next, rules, &mut HashSet::new()) {
                        found.push((i, Some(next)));
                    }
                }
            }
            _ => {}
        }
    }
    match found.as_slice() {
        [] => fail(format!(
            "rule `{name}` neither holds a `fold(…)` as an element of its own nor calls a rule \
             that leads to one"
        )),
        [(i, None)] => {
            let ModelPattern::Fold {
                pattern, binding, ..
            } = &v.pattern[*i]
            else {
                unreachable!()
            };
            match &**pattern {
                ModelPattern::RuleCall { rule_path, .. }
                    if rule_path
                        .get_ident()
                        .and_then(|id| rules.get(&id.to_string()))
                        .is_some_and(|r| r.params.iter().all(is_value)) => {}
                other => {
                    return Err(err(
                        other.span(),
                        stream,
                        "the item of a streamed `fold` is a call of a rule of the grammar, whose \
                         declared type is what the step receives"
                            .to_string(),
                    ))
                }
            }
            if let Some(b) = binding {
                let mut used = HashSet::new();
                for p in &v.pattern[i + 1..] {
                    idents_of_pattern(p, &mut used);
                }
                if used.contains(&b.to_string()) {
                    return Err(err(
                        b.span(),
                        stream,
                        format!(
                            "`{b}`, the fold's value, is used by an element after the fold; it \
                             is known only to the action"
                        ),
                    ));
                }
            }
            Ok((*i, None))
        }
        [one] => Ok(*one),
        _ => fail(format!(
            "rule `{name}` has more than one element that leads to a `fold(…)`; a stream goes \
             through exactly one"
        )),
    }
}

fn is_value(p: &RuleParameter) -> bool {
    match &p.ty {
        None => false,
        Some(syn::Type::Path(t)) => t.path.segments.last().is_none_or(|s| s.ident != "Rule"),
        Some(_) => true,
    }
}

fn reaches_fold(rule: &Rule, rules: &HashMap<String, &Rule>, seen: &mut HashSet<String>) -> bool {
    if !seen.insert(rule.name.to_string()) || rule.variants.len() != 1 {
        return false;
    }
    rule.variants[0].pattern.iter().any(|p| match p {
        ModelPattern::Fold { merge: None, .. } => true,
        ModelPattern::RuleCall { rule_path, .. } => rule_path
            .get_ident()
            .and_then(|id| rules.get(&id.to_string()))
            .is_some_and(|r| reaches_fold(r, rules, seen)),
        _ => false,
    })
}

/// What crosses a stop in `rule`: the values bound before `at` that are used
/// after it, and those bound after it that the action uses - with types.
#[allow(clippy::type_complexity)]
fn crossings(
    rule: &Rule,
    at: usize,
    rules: &HashMap<String, &Rule>,
    grammar: &GrammarDefinition,
    stream: &str,
) -> syn::Result<(Vec<(syn::Ident, syn::Type)>, Vec<(syn::Ident, syn::Type)>)> {
    let v = &rule.variants[0];
    let mut action = HashSet::new();
    idents_of_tokens(&v.action, &mut action);
    // What is used after the prefix: by the path element (a fold's item
    // arguments, init and step are evaluated between blocks), the suffix
    // and the action. The arguments of a call that continues the path are
    // evaluated in the prefix, so they do not count.
    let mut after = action.clone();
    match &v.pattern[at] {
        p @ ModelPattern::Fold { .. } => idents_of_pattern(p, &mut after),
        ModelPattern::RuleCall { .. } => {}
        _ => unreachable!(),
    }
    for p in &v.pattern[at + 1..] {
        idents_of_pattern(p, &mut after);
    }
    let typed = |bound: Vec<(syn::Ident, &ModelPattern)>, used: &HashSet<String>| {
        let mut out = Vec::new();
        for (id, p) in bound {
            if !used.contains(&id.to_string()) {
                continue;
            }
            match binding_type(p, rules, grammar) {
                Some(ty) if !borrows(&ty.to_token_stream()) => out.push((id, ty)),
                Some(ty) => {
                    return Err(err(
                        id.span(),
                        stream,
                        format!(
                            "`{id}` is kept from one block of input to the next, and its type \
                             `{}` borrows the input",
                            ty.to_token_stream().to_string().replace("& '", "&'")
                        ),
                    ))
                }
                None => {
                    return Err(err(
                        id.span(),
                        stream,
                        format!(
                            "`{id}` is kept from one block of input to the next, so its type \
                             must be known: bind a call of a rule (its declared type) or a \
                             built-in of fixed type (`ident`, `u32`, `dec<T>(…)`, `count(…)`, …)"
                        ),
                    ))
                }
            }
        }
        Ok(out)
    };
    let mut before = Vec::new();
    for p in &v.pattern[..at] {
        bindings_of(p, &mut before);
    }
    let mut later = Vec::new();
    for p in &v.pattern[at + 1..] {
        bindings_of(p, &mut later);
    }
    let carried = typed(before, &after)?;
    let returned = typed(later, &action)?;
    for p in &rule.params {
        if let Some(ty) = &p.ty {
            if borrows(&ty.to_token_stream()) {
                return Err(err(
                    p.name.span(),
                    stream,
                    format!(
                        "parameter `{}` of rule `{}` borrows the input",
                        p.name, rule.name
                    ),
                ));
            }
        }
    }
    if borrows(&rule.return_type.to_token_stream()) {
        return Err(err(
            rule.name.span(),
            stream,
            format!(
                "rule `{}` returns a type that borrows the input, and its value is made after \
                 the input it was read from is gone",
                rule.name
            ),
        ));
    }
    Ok((carried, returned))
}

/// The bindings an element of a sequence makes visible to what follows it.
fn bindings_of<'p>(p: &'p ModelPattern, out: &mut Vec<(syn::Ident, &'p ModelPattern)>) {
    match p {
        ModelPattern::Lit {
            binding: Some(b), ..
        }
        | ModelPattern::RuleCall {
            binding: Some(b), ..
        }
        | ModelPattern::Group {
            binding: Some(b), ..
        }
        | ModelPattern::Recover {
            binding: Some(b), ..
        }
        | ModelPattern::Until {
            binding: Some(b), ..
        }
        | ModelPattern::Count {
            binding: Some(b), ..
        }
        | ModelPattern::Fold {
            binding: Some(b), ..
        } => out.push((b.clone(), p)),
        ModelPattern::SpanBinding(inner, span, _) => {
            bindings_of(inner, out);
            out.push((span.clone(), p));
        }
        // `name:peek(p)` binds what `p` would: its type is the type of `p`.
        ModelPattern::Peek(inner, Some(b), _) => out.push((b.clone(), value_source(inner))),
        ModelPattern::Group {
            binding: None,
            alts,
            ..
        } if alts.len() == 1 => {
            for q in &alts[0].0 {
                bindings_of(q, out);
            }
        }
        ModelPattern::Bracketed(seq, _)
        | ModelPattern::Braced(seq, _)
        | ModelPattern::Parenthesized(seq, _) => {
            for q in seq {
                bindings_of(q, out);
            }
        }
        _ => {}
    }
}

/// The pattern a lookahead's value comes from, for its type: the one inside
/// it, seen through the groups and lookaheads that pass a value on unchanged.
fn value_source(p: &ModelPattern) -> &ModelPattern {
    match p {
        ModelPattern::Group {
            binding: None,
            alts,
            ..
        } if alts.len() == 1 && alts[0].0.len() == 1 => value_source(&alts[0].0[0]),
        ModelPattern::Peek(inner, _, _) => value_source(inner),
        _ => p,
    }
}

/// The type of what `p` binds, where it is known without inference.
fn binding_type(
    p: &ModelPattern,
    rules: &HashMap<String, &Rule>,
    grammar: &GrammarDefinition,
) -> Option<syn::Type> {
    match p {
        ModelPattern::Count { .. } => Some(syn::parse_quote!(usize)),
        ModelPattern::SpanBinding(..) => Some(syn::parse_quote!(::core::ops::Range<usize>)),
        ModelPattern::RuleCall {
            rule_path,
            generics,
            ..
        } => {
            let name = rule_path.get_ident()?.to_string();
            if let Some(r) = rules.get(&name) {
                return r
                    .params
                    .iter()
                    .all(is_value)
                    .then(|| r.return_type.clone())
                    .filter(|_| r.generics.params.is_empty());
            }
            if let Some(e) = grammar.extern_rules.iter().find(|e| e.name == name) {
                return e.generics.params.is_empty().then(|| e.return_type.clone());
            }
            match name.as_str() {
                "ident" | "intern" => Some(syn::parse_quote!(::winnow_grammar::Symbol)),
                "char" | "any" => Some(syn::parse_quote!(char)),
                "byte" => Some(syn::parse_quote!(u8)),
                "dec" => generics.first().cloned(),
                n @ ("u8" | "u16" | "u32" | "u64" | "u128" | "usize" | "i8" | "i16" | "i32"
                | "i64" | "i128" | "isize" | "f32" | "f64" | "bool") => syn::parse_str(n).ok(),
                _ => None,
            }
        }
        _ => None,
    }
}

/// Does a type name a lifetime other than `'static`?
pub fn borrows(ty: &TokenStream) -> bool {
    let mut tokens = ty.clone().into_iter().peekable();
    while let Some(t) = tokens.next() {
        match t {
            TokenTree::Punct(p) if p.as_char() == '\'' => {
                if let Some(TokenTree::Ident(id)) = tokens.peek() {
                    if id != "static" {
                        return true;
                    }
                }
            }
            TokenTree::Group(g) if borrows(&g.stream()) => return true,
            _ => {}
        }
    }
    false
}

/// Every identifier in a token stream - a superset of the values it uses.
pub fn idents_of_tokens(ts: &TokenStream, out: &mut HashSet<String>) {
    for t in ts.clone() {
        match t {
            TokenTree::Ident(id) => {
                out.insert(id.to_string());
            }
            TokenTree::Group(g) => idents_of_tokens(&g.stream(), out),
            _ => {}
        }
    }
}

/// Every identifier a pattern's expressions mention: arguments, guards,
/// computed bounds, a fold's init and step, the closure of a `recover`.
pub fn idents_of_pattern(p: &ModelPattern, out: &mut HashSet<String>) {
    match p {
        ModelPattern::RuleCall { args, .. } => {
            for a in args {
                match a {
                    Argument::Value(_, e) => idents_of_tokens(&e.to_token_stream(), out),
                    Argument::Positional(q) | Argument::Named(_, q) => idents_of_pattern(q, out),
                }
            }
        }
        ModelPattern::Guard { cond, .. } => idents_of_tokens(&cond.to_token_stream(), out),
        ModelPattern::Bounded {
            pattern, dynamic, ..
        } => {
            if let Some(d) = dynamic {
                idents_of_tokens(&d.min.to_token_stream(), out);
                if let crate::parser::DynMax::To(e) = &d.max {
                    idents_of_tokens(&e.to_token_stream(), out);
                }
            }
            idents_of_pattern(pattern, out);
        }
        ModelPattern::Fold {
            pattern,
            init,
            step,
            sep,
            computed,
            ..
        } => {
            idents_of_pattern(pattern, out);
            if let Some(sep) = sep {
                idents_of_pattern(sep, out);
            }
            if let Some(c) = computed {
                for e in c.min.iter().chain(c.max.iter()) {
                    idents_of_tokens(&e.to_token_stream(), out);
                }
            }
            idents_of_tokens(&init.to_token_stream(), out);
            idents_of_tokens(&step.to_token_stream(), out);
        }
        ModelPattern::Group { alts, .. } => {
            for (seq, _, _) in alts {
                for q in seq {
                    idents_of_pattern(q, out);
                }
            }
        }
        ModelPattern::Bracketed(seq, _)
        | ModelPattern::Braced(seq, _)
        | ModelPattern::Parenthesized(seq, _) => {
            for q in seq {
                idents_of_pattern(q, out);
            }
        }
        ModelPattern::Optional(q, _)
        | ModelPattern::Repeat(q, _)
        | ModelPattern::Plus(q, _)
        | ModelPattern::SpanBinding(q, _, _)
        | ModelPattern::Peek(q, _, _)
        | ModelPattern::Not(q, _)
        | ModelPattern::LexicalScope(q, _)
        | ModelPattern::SpacedScope(q, _) => idents_of_pattern(q, out),
        ModelPattern::Until { pattern, .. } | ModelPattern::Count { pattern, .. } => {
            idents_of_pattern(pattern, out)
        }
        ModelPattern::Recover {
            body, sync, make, ..
        } => {
            idents_of_pattern(body, out);
            idents_of_pattern(sync, out);
            if let Some(make) = make {
                idents_of_tokens(&make.to_token_stream(), out);
            }
        }
        ModelPattern::Cut(_) | ModelPattern::Lit { .. } | ModelPattern::Fail { .. } => {}
    }
}
