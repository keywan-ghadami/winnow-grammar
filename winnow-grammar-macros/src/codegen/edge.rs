//! Edge tracking for a grammar with a `#[stream]` rule (ADR 27 §3): every
//! parser the generator writes is wrapped in `rt::edge`, which notes in the
//! context when the parser may have depended on where its input ends.
//!
//! The note is sound when `k` is at least how far any parser of the grammar
//! looks past the position it stops at, and past the position it began at
//! when it fails. Every position a parse reaches it reaches through a parser
//! that stopped there, and that parser checked `k` bytes; so whatever looks
//! at most `k` bytes on from there was checked already. Only a scan with no
//! bound - `string`'s search for its closing quote - fails further away, and
//! it has a check of its own (`rt::edge_quoted`).

use super::Codegen;
use proc_macro2::{Span, TokenStream};
use quote::quote_spanned;
use winnow_grammar_model::model::{Argument, GrammarDefinition, ModelPattern, Rule};

/// The `k` of a grammar: the longest literal, and the furthest a built-in it
/// uses looks.
pub fn lookahead(grammar: &GrammarDefinition) -> usize {
    let mut k = 1;
    for r in &grammar.rules {
        for v in &r.variants {
            for p in &v.pattern {
                walk(p, &mut k);
            }
        }
    }
    k
}

fn walk(p: &ModelPattern, k: &mut usize) {
    match p {
        ModelPattern::Lit { lit, .. } => {
            let n = match lit {
                syn::Lit::Str(s) => s.value().len(),
                syn::Lit::Char(c) => c.value().len_utf8(),
                // `b"…"`: counted as one byte, a literal cut by the end of
                // the window failed for good and the stream did not read on.
                syn::Lit::ByteStr(b) => b.value().len(),
                _ => 1,
            };
            *k = (*k).max(n);
        }
        ModelPattern::RuleCall {
            rule_path, args, ..
        } => {
            let n = match rule_path
                .segments
                .last()
                .map(|s| s.ident.to_string())
                .as_deref()
            {
                // A character decoded from UTF-8, or a run that stops at
                // one: up to four bytes.
                Some("any" | "alpha1" | "ident" | "raw_ident" | "string") => 4,
                // `'\n'`, `'𝄞'`: the quotes and four bytes.
                Some("char") => 6,
                // `infinity`.
                Some("f32" | "f64") => 8,
                Some("bool") => 5,
                Some("line_ending") => 2,
                Some(
                    "u8" | "u16" | "u32" | "u64" | "u128" | "usize" | "i8" | "i16" | "i32" | "i64"
                    | "i128" | "isize",
                ) => 2,
                _ => 1,
            };
            *k = (*k).max(n);
            for a in args {
                if let Argument::Positional(q) | Argument::Named(_, q) = a {
                    walk(q, k);
                }
            }
        }
        ModelPattern::Group { alts, .. } => {
            for (seq, _, _) in alts {
                for q in seq {
                    walk(q, k);
                }
            }
        }
        ModelPattern::Bracketed(seq, _)
        | ModelPattern::Braced(seq, _)
        | ModelPattern::Parenthesized(seq, _) => {
            for q in seq {
                walk(q, k);
            }
        }
        ModelPattern::Optional(q, _)
        | ModelPattern::Repeat(q, _)
        | ModelPattern::Plus(q, _)
        | ModelPattern::SpanBinding(q, _, _)
        | ModelPattern::Peek(q, _, _)
        | ModelPattern::Not(q, _)
        | ModelPattern::LexicalScope(q, _)
        | ModelPattern::SpacedScope(q, _) => walk(q, k),
        ModelPattern::Bounded { pattern, .. }
        | ModelPattern::Until { pattern, .. }
        | ModelPattern::Count { pattern, .. } => walk(pattern, k),
        ModelPattern::Fold { pattern, sep, .. } => {
            walk(pattern, k);
            if let Some(sep) = sep {
                walk(sep, k);
            }
        }
        ModelPattern::Recover { body, sync, .. } => {
            walk(body, k);
            walk(sync, k);
        }
        ModelPattern::Cut(_) | ModelPattern::Fail { .. } | ModelPattern::Guard { .. } => {}
    }
}

/// Whether an item of a stream may record a failure past its own end, so
/// that an error further on has to be diagnosed with it (ADR 27 §3,
/// *Errors*). The parse in memory records a failure where a repetition, an
/// option, a `fold`, a `recover` or a rule's alternatives swallow it; one of
/// them reaches past where the item ends only when the attempt it gave up
/// could have read more than one token first. A grammar without such an
/// attempt in what its stream rules reach - rows, `n:i64 ","?` - records
/// nothing an item further on has to beat, and is generated without the
/// tracking (`rt::edge_reach`) that tells which items do.
///
/// Conservative: a call of a rule of the grammar, a hand-written parser and
/// `string` (whose errors may lie inside it) count as reading more than a
/// token, and lookahead counts like anything else.
pub fn reaches(
    grammar: &GrammarDefinition,
    streams: &winnow_grammar_model::stream::Streams,
) -> bool {
    if !streams.any() {
        return false;
    }
    use std::collections::HashMap;
    let rules: HashMap<String, &winnow_grammar_model::model::Rule> = grammar
        .rules
        .iter()
        .map(|r| (r.name.to_string(), r))
        .collect();
    let mut todo: Vec<String> = streams.paths.keys().cloned().collect();
    // The implicit whitespace skip is reached by every syntactic rule.
    if rules.contains_key("WS") {
        todo.push("WS".to_string());
    }
    let mut seen = std::collections::HashSet::new();
    while let Some(name) = todo.pop() {
        if !seen.insert(name.clone()) {
            continue;
        }
        let Some(rule) = rules.get(&name) else {
            continue;
        };
        if rule.variants.len() > 1
            && rule
                .variants
                .iter()
                .any(|v| !begins_only(&v.pattern, &rules))
        {
            return true;
        }
        // The fold a stream hands out: its last attempt ends it, and the
        // driver diagnoses that one itself. Only its item is looked into.
        let fold_at = streams
            .paths
            .values()
            .filter_map(|p| p.levels.last())
            .find(|l| l.rule == name)
            .map(|l| l.at);
        for v in &rule.variants {
            for (i, p) in v.pattern.iter().enumerate() {
                let (p, sep) = match p {
                    ModelPattern::Fold { pattern, sep, .. } if Some(i) == fold_at => {
                        (&**pattern, sep.as_deref())
                    }
                    p => (p, None),
                };
                if swallows_far(p, &rules, &mut todo)
                    || sep.is_some_and(|s| swallows_far(s, &rules, &mut todo))
                {
                    return true;
                }
            }
        }
    }
    false
}

/// A sequence that fails only where it begins: its first element does, and
/// what follows cannot fail.
fn begins_only(
    seq: &[ModelPattern],
    rules: &std::collections::HashMap<String, &winnow_grammar_model::model::Rule>,
) -> bool {
    let mut rest = seq.iter().skip_while(|p| matches!(p, ModelPattern::Cut(_)));
    match rest.next() {
        None => true,
        Some(first) => atomic(first, rules) && rest.all(infallible),
    }
}

/// A pattern that matches, if only nothing.
fn infallible(p: &ModelPattern) -> bool {
    match p {
        ModelPattern::Optional(..)
        | ModelPattern::Repeat(..)
        | ModelPattern::Count { .. }
        | ModelPattern::Cut(_) => true,
        ModelPattern::Fold { min, .. } => *min == 0,
        ModelPattern::Bounded { min, dynamic, .. } => *min == 0 && dynamic.is_none(),
        ModelPattern::SpanBinding(q, _, _)
        | ModelPattern::LexicalScope(q, _)
        | ModelPattern::SpacedScope(q, _) => infallible(q),
        _ => false,
    }
}

/// A pattern that fails only where it begins: a literal, a built-in token,
/// or a group of sequences that do.
fn atomic(
    p: &ModelPattern,
    rules: &std::collections::HashMap<String, &winnow_grammar_model::model::Rule>,
) -> bool {
    match p {
        ModelPattern::Lit { .. } => true,
        ModelPattern::RuleCall {
            rule_path, args, ..
        } => {
            let name = rule_path.segments.last().map(|s| s.ident.to_string());
            rule_path.segments.len() == 1
                && args.is_empty()
                && !name.as_ref().is_some_and(|n| rules.contains_key(n))
                && !matches!(name.as_deref(), Some("string") | None)
        }
        ModelPattern::SpanBinding(q, _, _)
        | ModelPattern::LexicalScope(q, _)
        | ModelPattern::SpacedScope(q, _) => atomic(q, rules),
        ModelPattern::Group { alts, .. } => alts.iter().all(|(seq, _, _)| begins_only(seq, rules)),
        _ => false,
    }
}

/// Does `p` hold a swallowing point whose attempt is not atomic? Collects the
/// rules it calls.
fn swallows_far(
    p: &ModelPattern,
    rules: &std::collections::HashMap<String, &winnow_grammar_model::model::Rule>,
    todo: &mut Vec<String>,
) -> bool {
    let attempt = |q: &ModelPattern| !atomic(q, rules);
    match p {
        ModelPattern::Optional(q, _) | ModelPattern::Repeat(q, _) | ModelPattern::Plus(q, _) => {
            attempt(q) || swallows_far(q, rules, todo)
        }
        ModelPattern::Bounded { pattern, .. } | ModelPattern::Count { pattern, .. } => {
            attempt(pattern) || swallows_far(pattern, rules, todo)
        }
        ModelPattern::Fold { pattern, sep, .. } => {
            attempt(pattern)
                || swallows_far(pattern, rules, todo)
                || sep
                    .as_deref()
                    .is_some_and(|s| attempt(s) || swallows_far(s, rules, todo))
        }
        ModelPattern::Recover { .. } => true,
        ModelPattern::RuleCall {
            rule_path, args, ..
        } => {
            if let Some(s) = rule_path.segments.last()
                && rules.contains_key(&s.ident.to_string())
            {
                todo.push(s.ident.to_string());
            }
            args.iter().any(|a| match a {
                Argument::Positional(q) | Argument::Named(_, q) => swallows_far(q, rules, todo),
                _ => false,
            })
        }
        ModelPattern::Group { alts, .. } => alts
            .iter()
            .any(|(seq, _, _)| seq.iter().any(|q| swallows_far(q, rules, todo))),
        ModelPattern::Bracketed(seq, _)
        | ModelPattern::Braced(seq, _)
        | ModelPattern::Parenthesized(seq, _) => seq.iter().any(|q| swallows_far(q, rules, todo)),
        ModelPattern::SpanBinding(q, _, _)
        | ModelPattern::Peek(q, _, _)
        | ModelPattern::Not(q, _)
        | ModelPattern::LexicalScope(q, _)
        | ModelPattern::SpacedScope(q, _) => swallows_far(q, rules, todo),
        ModelPattern::Until { pattern, .. } => swallows_far(pattern, rules, todo),
        ModelPattern::Lit { .. }
        | ModelPattern::Cut(_)
        | ModelPattern::Fail { .. }
        | ModelPattern::Guard { .. } => false,
    }
}

/// Whether `p`, when it succeeds, looked at nothing past where it stopped: a
/// literal, or a group, or a call of a rule of this grammar, whose every
/// alternative ends with such a pattern. What it parsed before its last part
/// is wrapped in `rt::edge` itself, so a success of `p` that ends at the end
/// of its input does not depend on it, and `rt::edge_exact` notes only its
/// failures: an item of a stream that ends where the input read so far ends
/// is taken before the next read.
pub fn ends_exact(p: &ModelPattern, rules: &[Rule], seen: &mut Vec<String>) -> bool {
    let seq_ends_exact = |seq: &[ModelPattern], seen: &mut Vec<String>| {
        seq.last().is_some_and(|q| ends_exact(q, rules, seen))
    };
    match p {
        ModelPattern::Lit { .. } => true,
        ModelPattern::Group { alts, .. } => {
            !alts.is_empty() && alts.iter().all(|(seq, _, _)| seq_ends_exact(seq, seen))
        }
        ModelPattern::SpanBinding(q, _, _) => ends_exact(q, rules, seen),
        ModelPattern::RuleCall {
            rule_path, args, ..
        } => {
            let Some(name) = rule_path.get_ident().map(|i| i.to_string()) else {
                return false;
            };
            if !args.is_empty() || seen.contains(&name) {
                return false;
            }
            let Some(rule) = rules.iter().find(|r| r.name == name) else {
                return false;
            };
            seen.push(name);
            let exact = !rule.variants.is_empty()
                && rule
                    .variants
                    .iter()
                    .all(|v| seq_ends_exact(&v.pattern, seen));
            seen.pop();
            exact
        }
        _ => false,
    }
}

/// How many bytes, at the least, only literals matched at the end of a
/// success of `p`: what lies between the last success in it that looked past
/// its end and the end of `p`. A call of a covered rule whose tail is `k` or
/// more needs no check of its success either - every success in it that
/// needed one ended at least `k` bytes before the call did.
pub fn exact_tail(p: &ModelPattern, rules: &[Rule], seen: &mut Vec<String>) -> usize {
    if let Some(n) = literal_only(p, rules, seen) {
        return n;
    }
    match p {
        ModelPattern::Group { alts, .. } => alts
            .iter()
            .map(|(seq, _, _)| seq_tail(seq, rules, seen))
            .min()
            .unwrap_or(0),
        ModelPattern::SpanBinding(q, _, _) => exact_tail(q, rules, seen),
        ModelPattern::RuleCall { .. } => match called(p, rules, seen) {
            Some(rule) => {
                let name = rule.name.to_string();
                seen.push(name);
                let n = rule
                    .variants
                    .iter()
                    .map(|v| seq_tail(&v.pattern, rules, seen))
                    .min()
                    .unwrap_or(0);
                seen.pop();
                n
            }
            None => 0,
        },
        _ => 0,
    }
}

fn seq_tail(seq: &[ModelPattern], rules: &[Rule], seen: &mut Vec<String>) -> usize {
    let Some((last, before)) = seq.split_last() else {
        return 0;
    };
    match literal_only(last, rules, seen) {
        Some(n) => n + seq_tail(before, rules, seen),
        None => exact_tail(last, rules, seen),
    }
}

/// The rule a plain call (no arguments, not yet being looked into) of a rule
/// of this grammar calls.
fn called<'r>(p: &ModelPattern, rules: &'r [Rule], seen: &[String]) -> Option<&'r Rule> {
    let ModelPattern::RuleCall {
        rule_path, args, ..
    } = p
    else {
        return None;
    };
    let name = rule_path.get_ident()?.to_string();
    if !args.is_empty() || seen.contains(&name) {
        return None;
    }
    rules.iter().find(|r| r.name == name)
}

/// The fewest bytes `p` matches, when only literals match in every success of
/// it; `None` otherwise.
fn literal_only(p: &ModelPattern, rules: &[Rule], seen: &mut Vec<String>) -> Option<usize> {
    let seq_min = |seq: &[ModelPattern], seen: &mut Vec<String>| {
        seq.iter()
            .map(|q| literal_only(q, rules, seen))
            .sum::<Option<usize>>()
    };
    match p {
        ModelPattern::Lit { lit, .. } => Some(match lit {
            syn::Lit::Str(s) => s.value().len(),
            syn::Lit::Char(c) => c.value().len_utf8(),
            syn::Lit::ByteStr(b) => b.value().len(),
            // A byte, or a literal whose length is not read here: one byte
            // at the least.
            _ => 1,
        }),
        ModelPattern::SpanBinding(q, _, _) => literal_only(q, rules, seen),
        ModelPattern::Group { alts, .. } if !alts.is_empty() => alts
            .iter()
            .map(|(seq, _, _)| seq_min(seq, seen))
            .collect::<Option<Vec<usize>>>()?
            .into_iter()
            .min(),
        ModelPattern::RuleCall { .. } => {
            let rule = called(p, rules, seen)?;
            if rule.variants.is_empty() {
                return None;
            }
            seen.push(rule.name.to_string());
            let n = rule
                .variants
                .iter()
                .map(|v| seq_min(&v.pattern, seen))
                .collect::<Option<Vec<usize>>>()
                .and_then(|v| v.into_iter().min());
            seen.pop();
            n
        }
        _ => None,
    }
}

/// The rules whose tracked copy checks only failures (ADR 27 §3,
/// *Covered rules*): every rule of the tracked copy but `WS`, the templates
/// (inlined where they are called), the rules of a stream's path (which the
/// stream's own steps parse) and the rules that may fail after a part of
/// them succeeded ([`fails_late`]).
///
/// Inside such a rule a success needs no check of its own. One on the path
/// the parse keeps ends no later than the call of the rule, and every call
/// of it from where successes are checked is wrapped in the full
/// `rt::edge` - which then notes it. One on a path the parse abandons is
/// followed by the failure that abandoned it, which begins no earlier than
/// that success ended and is itself wrapped - which notes it. Lookahead
/// (`peek`, `not`, an `until`'s terminator), `recover` and the arguments of
/// a built-in are generated with full checks wherever they stand, since
/// what they matched past their end is not part of the rule's own.
pub fn covered_rules(
    grammar: &GrammarDefinition,
    tracked: &std::collections::HashSet<String>,
    streams: &winnow_grammar_model::stream::Streams,
) -> std::collections::HashSet<String> {
    let on_path = |name: &str| {
        streams
            .paths
            .values()
            .any(|path| path.levels.iter().any(|l| l.rule == name))
    };
    grammar
        .rules
        .iter()
        .filter(|r| {
            let name = r.name.to_string();
            tracked.contains(&name)
                && name != "WS"
                && !on_path(&name)
                && !super::is_template(r)
                && !fails_late(r)
        })
        .map(|r| r.name.to_string())
        .collect()
}

/// Whether `rule` may fail after a part of it succeeded, other than through
/// a pattern: an action, a group's action, or a fold's `init`, `step` or
/// `merge` that may fail ([`may_fail`]). Such a failure is noted where the
/// rule began, so the successes before it need checks of their own.
pub fn fails_late(rule: &Rule) -> bool {
    fn pattern_fails_late(p: &ModelPattern) -> bool {
        let own = match p {
            ModelPattern::Group { alts, .. } => alts
                .iter()
                .any(|(_, action, _)| action.as_ref().is_some_and(may_fail)),
            ModelPattern::Fold {
                init, step, merge, ..
            } => {
                use quote::ToTokens;
                may_fail(&init.to_token_stream())
                    || may_fail(&step.to_token_stream())
                    || merge
                        .as_ref()
                        .is_some_and(|m| may_fail(&m.to_token_stream()))
            }
            _ => false,
        };
        let mut child = false;
        winnow_grammar_model::frame::for_each_child(p, &mut |c| {
            child = child || pattern_fails_late(c);
        });
        own || child
    }
    rule.variants
        .iter()
        .any(|v| may_fail(&v.action) || v.pattern.iter().any(pattern_fails_late))
}

/// Whether Rust code may return an error: a `?`, a `return`, an `Err`, or a
/// macro other than the ones that only build a value or panic. Read off the
/// tokens, so it errs towards "may".
pub fn may_fail(tokens: &TokenStream) -> bool {
    const PURE: &[&str] = &[
        "vec",
        "format",
        "format_args",
        "matches",
        "assert",
        "assert_eq",
        "assert_ne",
        "debug_assert",
        "debug_assert_eq",
        "debug_assert_ne",
        "panic",
        "unreachable",
        "todo",
        "unimplemented",
        "write",
        "writeln",
        "print",
        "println",
        "eprint",
        "eprintln",
        "concat",
        "stringify",
        "dbg",
        "line",
        "column",
        "file",
        "env",
        "include_str",
    ];
    let mut prev_ident: Option<String> = None;
    for tt in tokens.clone() {
        match &tt {
            proc_macro2::TokenTree::Punct(p) if p.as_char() == '?' => return true,
            proc_macro2::TokenTree::Punct(p) if p.as_char() == '!' => {
                if prev_ident.as_deref().is_some_and(|m| !PURE.contains(&m)) {
                    return true;
                }
            }
            proc_macro2::TokenTree::Ident(i) if i == "return" || i == "Err" => return true,
            proc_macro2::TokenTree::Group(g) if may_fail(&g.stream()) => return true,
            _ => {}
        }
        prev_ident = match &tt {
            proc_macro2::TokenTree::Ident(i) => Some(i.to_string()),
            _ => None,
        };
    }
    false
}

impl Codegen<'_> {
    /// `f` with `inexact` set: for the inner pattern of a repetition.
    pub fn in_repetition<T>(&self, f: impl FnOnce() -> T) -> T {
        let was = self.inexact.replace(true);
        let r = f();
        self.inexact.set(was);
        r
    }

    /// `f` with `covering` set to `on`: for the body of a covered rule
    /// (`covered_rules`), and off for what in it is checked in full.
    pub fn with_covering<T>(&self, on: bool, f: impl FnOnce() -> T) -> T {
        let was = self.covering.replace(on);
        let r = f();
        self.covering.set(was);
        r
    }

    /// Whether `p` is a call of a covered rule, whose successes the call
    /// itself has to check - unless its [`exact_tail`] is `k` or more.
    fn calls_covered(&self, p: &ModelPattern) -> bool {
        matches!(p, ModelPattern::RuleCall { rule_path, .. }
            if rule_path.get_ident().is_some_and(|i| self.covered_rules.contains(&i.to_string())))
    }

    /// `p` wrapped in `rt::edge`, in a grammar that tracks edges; `p` as it
    /// is otherwise. `pattern` is what it parses, where that is known.
    pub fn edge(&self, p: TokenStream, pattern: Option<&ModelPattern>) -> TokenStream {
        if !self.streaming.get() {
            return p;
        }
        let span = Span::mixed_site();
        let k = self.edge_k;
        let quoted = matches!(pattern, Some(ModelPattern::RuleCall { rule_path, .. })
            if rule_path.is_ident("string") && !self.user_rules.contains("string"));
        let edge = if self.reach {
            quote_spanned! {span=> ::winnow_grammar::rt::edge_reach }
        } else {
            quote_spanned! {span=> ::winnow_grammar::rt::edge }
        };
        if quoted {
            quote_spanned! {span=> ::winnow_grammar::rt::edge_quoted(#k, b'"', #edge(#k, #p)) }
        } else if self.covering.get()
            || (!self.inexact.get()
                && pattern.is_some_and(|q| {
                    let rules = &self.grammar.rules;
                    ends_exact(q, rules, &mut Vec::new())
                        && (!self.calls_covered(q) || exact_tail(q, rules, &mut Vec::new()) >= k)
                }))
        {
            let edge = if self.reach {
                quote_spanned! {span=> ::winnow_grammar::rt::edge_reach_exact }
            } else {
                quote_spanned! {span=> ::winnow_grammar::rt::edge_exact }
            };
            quote_spanned! {span=> #edge(#k, #p) }
        } else {
            quote_spanned! {span=> #edge(#k, #p) }
        }
    }

    /// Whether spans are moved to the whole input's positions: in a
    /// stream's steps, and in every copy of a grammar with a `#[stream]`
    /// rule, whose plain copy a stream runs once its input is all there
    /// (`Pass::last`). In memory `origin` is 0.
    pub fn moves_spans(&self) -> bool {
        self.streaming.get() || self.dual
    }

    /// Where the parser stands now, as a position: in the whole input where
    /// spans are moved (a stream's steps, past a drop too, ADR 31), else in
    /// the input itself.
    pub fn here(&self) -> TokenStream {
        let input = &self.input_ident;
        let at = quote_spanned! {Span::mixed_site()=>
            ::winnow::combinator::empty.with_span().parse_next(#input).map(|(_, s)| s.start)?
        };
        if !self.moves_spans() {
            return at;
        }
        if !self.streams.drops {
            return quote_spanned! {Span::mixed_site()=> #at + ::winnow_grammar::Ctx::cx(&#input.state).origin };
        }
        // The parse borrows the input mutably: take its position first.
        quote_spanned! {Span::mixed_site()=> { let at = #at; ::winnow_grammar::Ctx::cx(&#input.state).pos(at) } }
    }
}
