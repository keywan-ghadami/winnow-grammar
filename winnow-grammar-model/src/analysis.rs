use crate::model::{Argument, GrammarDefinition, ModelPattern, Rule, RuleVariant};
use proc_macro2::{Ident, TokenStream};
use quote::{format_ident, quote, ToTokens};
use std::collections::{HashMap, HashSet, VecDeque};
use syn::visit::{self, Visit};
use syn::{parse_quote, Lit, Result};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReturnTypeKind {
    Empty,
    Primitive,
    Borrowed,
}

pub fn determine_return_type_kind(ty: &syn::Type) -> ReturnTypeKind {
    // 1. Check for borrowed
    struct LifetimeVisitor {
        has_lifetime_a: bool,
    }

    impl<'ast> Visit<'ast> for LifetimeVisitor {
        fn visit_lifetime(&mut self, i: &'ast syn::Lifetime) {
            if i.ident == "a" {
                self.has_lifetime_a = true;
            }
            visit::visit_lifetime(self, i);
        }
    }

    let mut visitor = LifetimeVisitor {
        has_lifetime_a: false,
    };
    visitor.visit_type(ty);

    if visitor.has_lifetime_a {
        return ReturnTypeKind::Borrowed;
    }

    // 2. Check for empty tuple
    if let syn::Type::Tuple(t) = ty {
        if t.elems.is_empty() {
            return ReturnTypeKind::Empty;
        }
    }

    // 3. Otherwise primitive/owned
    ReturnTypeKind::Primitive
}

/// Collects all custom keywords from the grammar
pub fn collect_custom_keywords(grammar: &GrammarDefinition) -> HashSet<String> {
    let mut kws = HashSet::new();
    grammar
        .rules
        .iter()
        .flat_map(|r| &r.variants)
        .for_each(|v| collect_from_patterns(&v.pattern, &mut kws));
    kws
}

/// Result of analyzing a pattern sequence for a Cut operator (`=>`)
pub struct CutAnalysis<'a> {
    pub pre_cut: &'a [ModelPattern],
    pub post_cut: &'a [ModelPattern],
}

/// Checks if a sequence contains a Cut operator and splits it.
pub fn find_cut<'a>(patterns: &'a [ModelPattern]) -> Option<CutAnalysis<'a>> {
    let idx = patterns
        .iter()
        .position(|p| matches!(p, ModelPattern::Cut(_)));
    idx.map(|idx| CutAnalysis {
        pre_cut: &patterns[0..idx],
        post_cut: &patterns[idx + 1..],
    })
}

/// Splits variants into recursive (starts with the rule name) and base cases.
pub fn split_left_recursive<'a>(
    rule_name: &Ident,
    variants: &'a [RuleVariant],
) -> (Vec<&'a RuleVariant>, Vec<&'a RuleVariant>) {
    let mut recursive = Vec::new();
    let mut base = Vec::new();

    for v in variants {
        if let Some(ModelPattern::RuleCall { rule_path: r, .. }) = v.pattern.first() {
            if r.is_ident(rule_name) {
                recursive.push(v);
                continue;
            }
        }
        base.push(v);
    }
    (recursive, base)
}

fn collect_from_patterns(patterns: &[ModelPattern], kws: &mut HashSet<String>) {
    for p in patterns {
        match p {
            ModelPattern::Lit {
                lit: Lit::Str(lit), ..
            } => {
                let s = lit.value();
                // Try to tokenize the string literal to find identifiers
                if let Ok(ts) = syn::parse_str::<proc_macro2::TokenStream>(&s) {
                    for token in ts {
                        let proc_macro2::TokenTree::Ident(ident) = token else {
                            continue;
                        };
                        let s = ident.to_string();
                        // If syn accepts it as an Ident, it's a candidate.
                        // We rely on syn::parse_str::<syn::Ident> to filter out reserved keywords.
                        // We also exclude "_" because it cannot be a struct name for custom_keyword!.
                        if s != "_" && syn::parse_str::<syn::Ident>(&s).is_ok() {
                            kws.insert(s);
                        }
                    }
                }
            }
            ModelPattern::RuleCall { args, .. } => {
                for arg in args {
                    match arg {
                        Argument::Positional(p) | Argument::Named(_, p) => {
                            collect_from_patterns(std::slice::from_ref(p), kws);
                        }
                        Argument::Value(..) => {}
                    }
                }
            }
            ModelPattern::Group { alts, .. } => alts
                .iter()
                .for_each(|(alt, _, _)| collect_from_patterns(alt, kws)),
            ModelPattern::Bracketed(s, _)
            | ModelPattern::Braced(s, _)
            | ModelPattern::Parenthesized(s, _) => collect_from_patterns(s, kws),
            ModelPattern::Optional(i, _)
            | ModelPattern::Repeat(i, _)
            | ModelPattern::Plus(i, _)
            | ModelPattern::Bounded { pattern: i, .. } => {
                collect_from_patterns(std::slice::from_ref(i), kws)
            }
            ModelPattern::SpanBinding(i, _, _) => {
                collect_from_patterns(std::slice::from_ref(i), kws)
            }
            ModelPattern::Recover { body, sync, .. } => {
                collect_from_patterns(std::slice::from_ref(body), kws);
                collect_from_patterns(std::slice::from_ref(sync), kws);
            }
            ModelPattern::Peek(i, _, _) | ModelPattern::Not(i, _) => {
                collect_from_patterns(std::slice::from_ref(i), kws)
            }
            ModelPattern::Until { pattern, .. } => {
                collect_from_patterns(std::slice::from_ref(pattern), kws);
            }
            ModelPattern::Count { pattern, .. } => {
                collect_from_patterns(std::slice::from_ref(pattern), kws);
            }
            ModelPattern::Fold { pattern, sep, .. } => {
                collect_from_patterns(std::slice::from_ref(pattern), kws);
                if let Some(sep) = sep {
                    collect_from_patterns(std::slice::from_ref(sep), kws);
                }
            }
            ModelPattern::LexicalScope(pattern, _) | ModelPattern::SpacedScope(pattern, _) => {
                collect_from_patterns(std::slice::from_ref(pattern), kws);
            }
            _ => {}
        }
    }
}

pub fn collect_bindings(patterns: &[ModelPattern]) -> Vec<Ident> {
    let mut bindings = Vec::new();
    for p in patterns {
        match p {
            ModelPattern::Lit {
                binding: Some(b), ..
            } => bindings.push(b.clone()),
            ModelPattern::RuleCall {
                binding: Some(b), ..
            } => bindings.push(b.clone()),
            ModelPattern::Repeat(inner, _)
            | ModelPattern::Plus(inner, _)
            | ModelPattern::Optional(inner, _)
            | ModelPattern::Bounded { pattern: inner, .. } => {
                bindings.extend(collect_bindings(std::slice::from_ref(inner)));
            }
            ModelPattern::Parenthesized(s, _)
            | ModelPattern::Bracketed(s, _)
            | ModelPattern::Braced(s, _) => {
                bindings.extend(collect_bindings(s));
            }
            ModelPattern::SpanBinding(inner, ident, _) => {
                bindings.push(ident.clone());
                bindings.extend(collect_bindings(std::slice::from_ref(inner)));
            }
            ModelPattern::Recover { binding, body, .. } => {
                if let Some(b) = binding {
                    bindings.push(b.clone());
                } else {
                    bindings.extend(collect_bindings(std::slice::from_ref(body)));
                }
            }
            ModelPattern::Peek(inner, binding, _) => {
                if let Some(b) = binding {
                    bindings.push(b.clone());
                } else {
                    bindings.extend(collect_bindings(std::slice::from_ref(inner)));
                }
            }
            ModelPattern::Group { binding, alts, .. } => {
                if let Some(b) = binding {
                    bindings.push(b.clone());
                } else {
                    for (alt, _, _) in alts {
                        bindings.extend(collect_bindings(alt));
                    }
                }
            }
            ModelPattern::Not(_, _) => {
                // Not(...) bindings are ignored/dropped because it only succeeds if inner fails.
            }
            ModelPattern::Until {
                binding, pattern, ..
            } => {
                if let Some(b) = binding {
                    bindings.push(b.clone());
                }
                bindings.extend(collect_bindings(std::slice::from_ref(pattern)));
            }
            ModelPattern::Count {
                binding: Some(b), ..
            }
            | ModelPattern::Fold {
                binding: Some(b), ..
            } => {
                bindings.push(b.clone());
            }
            ModelPattern::LexicalScope(pattern, _) | ModelPattern::SpacedScope(pattern, _) => {
                bindings.extend(collect_bindings(std::slice::from_ref(pattern)));
            }
            _ => {}
        }
    }
    bindings
}

/// Returns the sequence of tokens for `syn::parse::<Token>()`
pub fn resolve_token_types(
    lit: &syn::LitStr,
    custom_keywords: &HashSet<String>,
) -> Result<Vec<syn::Type>> {
    let s = lit.value();

    if custom_keywords.contains(&s) {
        let ident = format_ident!("{}", s);
        return Ok(vec![parse_quote!(kw::#ident)]);
    }

    match s.as_str() {
        "(" | ")" | "()" => {
            return Err(syn::Error::new(
                lit.span(),
                format!(
                    "Literal delimiter \"{}\" is not supported. Use paren(...) to match parenthesized content, or (...) for grouping.",
                    s
                ),
            ));
        }
        "[" | "]" | "[]" => {
            return Err(syn::Error::new(
                lit.span(),
                format!(
                    "Literal delimiter \"{}\" is not supported. Use [...] syntax to match bracketed content.",
                    s
                ),
            ));
        }
        "{" | "}" | "{}" => {
            return Err(syn::Error::new(
                lit.span(),
                format!(
                    "Literal delimiter \"{}\" is not supported. Use {{...}} syntax to match braced content.",
                    s
                ),
            ));
        }
        _ => {}
    }

    if s == "true" || s == "false" {
        return Err(syn::Error::new(
            lit.span(),
            format!(
                "Boolean literal '{}' cannot be used as a token. Use `lit_bool` parser instead.",
                s
            ),
        ));
    }
    if s.chars().next().is_some_and(|c| c.is_numeric()) {
        return Err(syn::Error::new(lit.span(),
            format!("Numeric literal '{}' cannot be used as a token. Use `integer` or `lit_int` parsers instead.", s)));
    }

    let ts: proc_macro2::TokenStream = syn::parse_str(&s)
        .map_err(|_| syn::Error::new(lit.span(), format!("Invalid token literal: '{}'", s)))?;

    let mut types = Vec::new();
    for token in ts {
        match token {
            proc_macro2::TokenTree::Punct(p) => {
                let c = p.as_char();
                let ty: syn::Type = syn::parse_str(&format!("Token![{}]", c)).map_err(|_| {
                    syn::Error::new(
                        lit.span(),
                        format!("Cannot map punctuation '{}' to Token!", c),
                    )
                })?;
                types.push(ty);
            }
            proc_macro2::TokenTree::Ident(i) => {
                let s = i.to_string();
                if custom_keywords.contains(&s) {
                    let ident = format_ident!("{}", s);
                    types.push(parse_quote!(kw::#ident));
                } else {
                    let ty: syn::Type =
                        syn::parse_str(&format!("Token![{}]", s)).map_err(|_| {
                            syn::Error::new(
                                lit.span(),
                                format!(
                                "Identifier '{}' is not a custom keyword and not a valid Token!",
                                s
                            ),
                            )
                        })?;
                    types.push(ty);
                }
            }
            _ => {
                return Err(syn::Error::new(
                    lit.span(),
                    "Literal contains unsupported token tree (Group or Literal)",
                ))
            }
        }
    }

    if types.is_empty() {
        return Err(syn::Error::new(
            lit.span(),
            "Empty string literal is not supported.",
        ));
    }

    Ok(types)
}

/// Helper for UPO: Returns a TokenStream for input.peek(...)
pub fn get_simple_peek(
    pattern: &ModelPattern,
    kws: &HashSet<String>,
) -> Result<Option<TokenStream>> {
    match pattern {
        ModelPattern::Lit {
            lit: Lit::Str(lit), ..
        } => {
            let token_types = resolve_token_types(lit, kws)?;
            if let Some(first_type) = token_types.first() {
                Ok(Some(quote!(#first_type)))
            } else {
                Ok(None)
            }
        }
        ModelPattern::Lit {
            lit: Lit::Char(_), ..
        } => Ok(Some(quote!(syn::LitChar))),
        ModelPattern::Lit { .. } => Ok(None),
        ModelPattern::Bracketed(_, _) => Ok(Some(quote!(syn::token::Bracket))),
        ModelPattern::Braced(_, _) => Ok(Some(quote!(syn::token::Brace))),
        ModelPattern::Parenthesized(_, _) => Ok(Some(quote!(syn::token::Paren))),
        ModelPattern::Optional(inner, _)
        | ModelPattern::Repeat(inner, _)
        | ModelPattern::Plus(inner, _)
        | ModelPattern::Bounded { pattern: inner, .. } => get_simple_peek(inner, kws),
        ModelPattern::SpanBinding(inner, _, _) => get_simple_peek(inner, kws),
        ModelPattern::Recover { body, .. } => get_simple_peek(body, kws),
        ModelPattern::Group { alts, .. } => {
            if alts.len() == 1 {
                if let Some(first) = alts[0].0.first() {
                    get_simple_peek(first, kws)
                } else {
                    Ok(None)
                }
            } else {
                Ok(None)
            }
        }
        ModelPattern::Peek(inner, _, _) => get_simple_peek(inner, kws),
        ModelPattern::Not(_, _) => Ok(None),
        ModelPattern::Until { .. } => Ok(None),
        ModelPattern::Count { pattern, .. } => get_simple_peek(pattern, kws),
        ModelPattern::LexicalScope(pattern, _) | ModelPattern::SpacedScope(pattern, _) => {
            get_simple_peek(pattern, kws)
        }
        _ => Ok(None),
    }
}

/// Helper for UPO: Returns a unique string key for the start token
pub fn get_peek_token_string(patterns: &[ModelPattern]) -> Option<String> {
    match patterns.first() {
        Some(ModelPattern::Lit {
            lit: Lit::Str(l), ..
        }) => Some(l.value()),
        Some(ModelPattern::Lit {
            lit: Lit::Char(l), ..
        }) => Some(l.value().to_string()),
        Some(ModelPattern::Lit { .. }) => None,
        Some(ModelPattern::Bracketed(_, _)) => Some("Bracket".to_string()),
        Some(ModelPattern::Braced(_, _)) => Some("Brace".to_string()),
        Some(ModelPattern::Parenthesized(_, _)) => Some("Paren".to_string()),
        Some(ModelPattern::Optional(inner, _))
        | Some(ModelPattern::Repeat(inner, _))
        | Some(ModelPattern::Plus(inner, _))
        | Some(ModelPattern::Bounded { pattern: inner, .. }) => {
            get_peek_token_string(std::slice::from_ref(&**inner))
        }
        Some(ModelPattern::SpanBinding(inner, _, _)) => {
            get_peek_token_string(std::slice::from_ref(&**inner))
        }
        Some(ModelPattern::Recover { body, .. }) => {
            get_peek_token_string(std::slice::from_ref(&**body))
        }
        Some(ModelPattern::Group { alts, .. }) => {
            if alts.len() == 1 {
                get_peek_token_string(&alts[0].0)
            } else {
                None
            }
        }
        Some(ModelPattern::Peek(inner, _, _)) => {
            get_peek_token_string(std::slice::from_ref(&**inner))
        }
        Some(ModelPattern::Not(_, _)) => None,
        Some(ModelPattern::Until { .. }) => None,
        Some(ModelPattern::Count { pattern, .. }) => {
            get_peek_token_string(std::slice::from_ref(&**pattern))
        }
        Some(ModelPattern::LexicalScope(pattern, _))
        | Some(ModelPattern::SpacedScope(pattern, _)) => {
            get_peek_token_string(std::slice::from_ref(&**pattern))
        }
        _ => None,
    }
}

/// The rules of `grammar` that consume at least one byte whenever they
/// match: the least fixpoint of [`always_consumes`] over every variant, so a
/// rule is in it only once a proof that does not lean on itself was found.
/// What a fold reads to leave out its zero-progress guard
/// (`rt::fold_recording`'s `may_be_empty`), so it errs the safe way: a rule
/// it is unsure of is left out.
pub fn consuming_rules(grammar: &GrammarDefinition) -> HashSet<String> {
    let mut consuming = HashSet::new();
    let mut changed = true;
    while changed {
        changed = false;
        for rule in &grammar.rules {
            let name = rule.name.to_string();
            if consuming.contains(&name) {
                continue;
            }
            // A parameter shadows a rule of the same name in the body: a
            // template's `item` stands for whatever a call passes, which may
            // match empty, not for the grammar's rule `item`.
            let unshadowed;
            let known = if rule.params.is_empty() {
                &consuming
            } else {
                unshadowed = consuming
                    .iter()
                    .filter(|n: &&String| !rule.params.iter().any(|p| p.name == n.as_str()))
                    .cloned()
                    .collect::<HashSet<_>>();
                &unshadowed
            };
            if rule
                .variants
                .iter()
                .all(|v| sequence_always_consumes(&v.pattern, known))
            {
                consuming.insert(name);
                changed = true;
            }
        }
    }
    consuming
}

fn sequence_always_consumes(seq: &[ModelPattern], consuming: &HashSet<String>) -> bool {
    seq.iter().any(|p| always_consumes(p, consuming))
}

/// Whether every match of `pattern` consumes input, given the rules
/// `consuming` already shows to (see [`consuming_rules`]). Conservative: a
/// rule outside `consuming` (a built-in such as `eof`, a rule of another
/// grammar, one written with a path) may match empty, and so may every
/// repetition that can stop at none, `until`, `peek`, `not`, a cut, a guard
/// and `recover`. A pattern that never matches (`fail`) consumes vacuously.
pub fn always_consumes(pattern: &ModelPattern, consuming: &HashSet<String>) -> bool {
    match pattern {
        ModelPattern::Lit { lit, .. } => match lit {
            Lit::Str(s) => !s.value().is_empty(),
            Lit::ByteStr(s) => !s.value().is_empty(),
            Lit::Char(_) | Lit::Byte(_) => true,
            _ => false,
        },
        ModelPattern::RuleCall { rule_path, .. } => {
            rule_path.leading_colon.is_none()
                && rule_path.segments.len() == 1
                && consuming.contains(&rule_path.segments[0].ident.to_string())
        }
        ModelPattern::Group { alts, .. } => {
            !alts.is_empty()
                && alts
                    .iter()
                    .all(|(seq, _, _)| sequence_always_consumes(seq, consuming))
        }
        ModelPattern::Bracketed(..)
        | ModelPattern::Braced(..)
        | ModelPattern::Parenthesized(..) => true,
        ModelPattern::Fail { .. } => true,
        ModelPattern::Plus(inner, _)
        | ModelPattern::SpanBinding(inner, _, _)
        | ModelPattern::LexicalScope(inner, _)
        | ModelPattern::SpacedScope(inner, _) => always_consumes(inner, consuming),
        ModelPattern::Bounded {
            pattern,
            min,
            dynamic,
            ..
        } => *min > 0 && dynamic.is_none() && always_consumes(pattern, consuming),
        ModelPattern::Fold {
            pattern,
            min,
            computed,
            ..
        } => *min > 0 && computed.is_none() && always_consumes(pattern, consuming),
        ModelPattern::Cut(_)
        | ModelPattern::Guard { .. }
        | ModelPattern::Optional(..)
        | ModelPattern::Repeat(..)
        | ModelPattern::Recover { .. }
        | ModelPattern::Peek(..)
        | ModelPattern::Not(..)
        | ModelPattern::Until { .. }
        | ModelPattern::Count { .. } => false,
    }
}

pub fn is_nullable(pattern: &ModelPattern) -> bool {
    match pattern {
        ModelPattern::Cut(_) | ModelPattern::Guard { .. } => true,
        ModelPattern::Lit { .. } => false,
        ModelPattern::RuleCall { .. } => true,
        ModelPattern::Group { alts, .. } => {
            alts.iter().any(|(seq, _, _)| seq.iter().all(is_nullable))
        }
        ModelPattern::Bracketed(_, _)
        | ModelPattern::Braced(_, _)
        | ModelPattern::Parenthesized(_, _) => false,
        ModelPattern::Optional(_, _) => true,
        ModelPattern::Repeat(_, _) => true,
        // `fold` is a zero-or-more repetition: it succeeds on empty input,
        // returning the initial accumulator - unless `min = n` asks for items.
        ModelPattern::Fold { pattern, min, .. } => *min == 0 || is_nullable(pattern),
        ModelPattern::Plus(inner, _) => is_nullable(inner),
        // `p{0,m}` matches nothing at all; above zero it is nullable only if
        // its element is.
        ModelPattern::Bounded { pattern, min, .. } => *min == 0 || is_nullable(pattern),
        ModelPattern::SpanBinding(inner, _, _) => is_nullable(inner),
        ModelPattern::Recover { .. } => true,
        ModelPattern::Peek(_, _, _) => true,
        ModelPattern::Not(_, _) => true,
        ModelPattern::Until { .. } => true,
        ModelPattern::Fail { .. } => false,
        ModelPattern::Count { pattern, .. } => is_nullable(pattern),
        ModelPattern::LexicalScope(pattern, _) => is_nullable(pattern),
        ModelPattern::SpacedScope(pattern, _) => is_nullable(pattern),
    }
}

// ==============================================================================
//  Graph Analysis & Diagnostics (Infinite Recursion, Ambiguity, Unused Rules)
// ==============================================================================

#[derive(Debug, Clone)]
pub struct GrammarAnalysis {
    pub nullable_rules: HashSet<String>,
    pub cycles: Vec<Vec<String>>,
    pub unused_rules: HashSet<String>,
    pub first_sets: HashMap<String, HashSet<String>>,
    pub errors: Vec<syn::Error>,
}

pub fn analyze_grammar(grammar: &GrammarDefinition) -> GrammarAnalysis {
    let mut nullable_rules = HashSet::new();

    // 1. Compute Nullable Fixpoint
    let mut changed = true;
    while changed {
        changed = false;
        for rule in &grammar.rules {
            let rule_name = rule.name.to_string();
            if nullable_rules.contains(&rule_name) {
                continue;
            }

            let mut is_rule_nullable = false;
            for variant in &rule.variants {
                if is_sequence_nullable(&variant.pattern, &nullable_rules) {
                    is_rule_nullable = true;
                    break;
                }
            }

            if is_rule_nullable {
                nullable_rules.insert(rule_name);
                changed = true;
            }
        }
    }

    // 2. Detect Cycles
    let cycles = find_cycles(grammar, &nullable_rules);

    // 3. Unused Rules
    let unused_rules = find_unused_rules(grammar);

    // 4. FIRST sets and Errors
    let (first_sets, errors) = compute_first_sets_and_errors(grammar, &nullable_rules);

    GrammarAnalysis {
        nullable_rules,
        cycles,
        unused_rules,
        first_sets,
        errors,
    }
}

fn is_sequence_nullable(patterns: &[ModelPattern], nullable_rules: &HashSet<String>) -> bool {
    for p in patterns {
        if !is_pattern_nullable_precise(p, nullable_rules) {
            return false;
        }
    }
    true
}

fn is_pattern_nullable_precise(pattern: &ModelPattern, nullable_rules: &HashSet<String>) -> bool {
    match pattern {
        ModelPattern::Cut(_) | ModelPattern::Guard { .. } => true,
        ModelPattern::Lit { .. } => false,
        ModelPattern::RuleCall { rule_path, .. } => {
            let name = rule_path.segments.last().unwrap().ident.to_string();
            // Note: This simple name check might be insufficient for qualified paths,
            // but for simple recursion checks it serves the baseline.
            // Ideally we should resolve paths, but here we assume local names match.
            nullable_rules.contains(&name)
        }
        ModelPattern::Group { alts, .. } => alts
            .iter()
            .any(|(seq, _, _)| is_sequence_nullable(seq, nullable_rules)),
        ModelPattern::Optional(_, _)
        | ModelPattern::Repeat(_, _)
        | ModelPattern::Recover { .. }
        | ModelPattern::Peek(_, _, _)
        | ModelPattern::Not(_, _)
        | ModelPattern::Until { .. } => true, // Peek/Not consume nothing
        ModelPattern::Plus(inner, _) => is_pattern_nullable_precise(inner, nullable_rules),
        ModelPattern::Bounded { pattern, min, .. } | ModelPattern::Fold { pattern, min, .. } => {
            *min == 0 || is_pattern_nullable_precise(pattern, nullable_rules)
        }
        ModelPattern::SpanBinding(inner, _, _) => {
            is_pattern_nullable_precise(inner, nullable_rules)
        }
        ModelPattern::Bracketed(_, _)
        | ModelPattern::Braced(..)
        | ModelPattern::Parenthesized(..) => false,
        ModelPattern::Fail { .. } => false,
        ModelPattern::Count { pattern, .. } => is_pattern_nullable_precise(pattern, nullable_rules),
        ModelPattern::LexicalScope(pattern, _) | ModelPattern::SpacedScope(pattern, _) => {
            is_pattern_nullable_precise(pattern, nullable_rules)
        }
    }
}

fn find_cycles(grammar: &GrammarDefinition, nullable_rules: &HashSet<String>) -> Vec<Vec<String>> {
    // If the user defined `WS` themselves, every syntactic rule calls it at
    // its start before reading a character - an implicit edge that is not in
    // the pattern. If `WS` in turn calls a syntactic rule (e.g. a lowercase
    // `comment`), the circle `WS -> comment -> WS` closes without any
    // progress; at runtime that is a stack overflow without a diagnostic.
    // With the edge in the graph, the cycle search finds it like any other
    // left recursion.
    let user_ws = grammar.rules.iter().any(|r| r.name == "WS");

    let mut adj = HashMap::new();
    for rule in &grammar.rules {
        let mut deps = HashSet::new();
        for variant in &rule.variants {
            collect_nullable_deps(&variant.pattern, nullable_rules, &mut deps);
        }
        if user_ws && !rule.is_lexical && rule.name != "WS" {
            deps.insert("WS".to_string());
        }
        adj.insert(rule.name.to_string(), deps);
    }

    let mut cycles = Vec::new();
    let mut visited = HashSet::new();
    let mut stack = Vec::new();
    let mut on_stack = HashSet::new();

    for rule in &grammar.rules {
        let name = rule.name.to_string();
        if !visited.contains(&name) {
            find_cycles_dfs(
                &name,
                &adj,
                &mut visited,
                &mut stack,
                &mut on_stack,
                &mut cycles,
            );
        }
    }
    cycles
}

fn find_cycles_dfs(
    u: &String,
    adj: &HashMap<String, HashSet<String>>,
    visited: &mut HashSet<String>,
    stack: &mut Vec<String>,
    on_stack: &mut HashSet<String>,
    cycles: &mut Vec<Vec<String>>,
) {
    visited.insert(u.clone());
    stack.push(u.clone());
    on_stack.insert(u.clone());

    if let Some(neighbors) = adj.get(u) {
        for v in neighbors {
            if on_stack.contains(v) {
                // Found cycle: v ... u -> v
                if let Some(pos) = stack.iter().position(|x| x == v) {
                    cycles.push(stack[pos..].to_vec());
                }
            } else if !visited.contains(v) {
                find_cycles_dfs(v, adj, visited, stack, on_stack, cycles);
            }
        }
    }

    on_stack.remove(u);
    stack.pop();
}

fn collect_nullable_deps(
    patterns: &[ModelPattern],
    nullable_rules: &HashSet<String>,
    deps: &mut HashSet<String>,
) {
    for p in patterns {
        match p {
            ModelPattern::RuleCall { rule_path, .. } => {
                let name = rule_path.segments.last().unwrap().ident.to_string();
                deps.insert(name.clone());
                if !nullable_rules.contains(&name) {
                    return;
                }
            }
            ModelPattern::Group { alts, .. } => {
                let mut group_nullable = false;
                for (alt, _, _) in alts {
                    collect_nullable_deps(alt, nullable_rules, deps);
                    if is_sequence_nullable(alt, nullable_rules) {
                        group_nullable = true;
                    }
                }
                if !group_nullable {
                    return;
                }
            }
            ModelPattern::Optional(inner, _) | ModelPattern::Repeat(inner, _) => {
                collect_nullable_deps(std::slice::from_ref(inner), nullable_rules, deps);
            }
            ModelPattern::Fold { pattern, min, .. } => {
                collect_nullable_deps(std::slice::from_ref(pattern), nullable_rules, deps);
                if *min > 0 && !is_pattern_nullable_precise(pattern, nullable_rules) {
                    return;
                }
            }
            ModelPattern::Plus(inner, _) => {
                collect_nullable_deps(std::slice::from_ref(inner), nullable_rules, deps);
                if !is_pattern_nullable_precise(inner, nullable_rules) {
                    return;
                }
            }
            // A bounded repetition behaves like `*` when it may match nothing
            // and like `+` when it must match at least once.
            ModelPattern::Bounded { pattern, min, .. } => {
                collect_nullable_deps(std::slice::from_ref(pattern), nullable_rules, deps);
                if *min > 0 && !is_pattern_nullable_precise(pattern, nullable_rules) {
                    return;
                }
            }
            ModelPattern::SpanBinding(inner, _, _) => {
                collect_nullable_deps(std::slice::from_ref(inner), nullable_rules, deps);
                if !is_pattern_nullable_precise(inner, nullable_rules) {
                    return;
                }
            }
            ModelPattern::Peek(inner, _, _) | ModelPattern::Not(inner, _) => {
                collect_nullable_deps(std::slice::from_ref(inner), nullable_rules, deps);
                // Peek/Not consume nothing, so we continue to next pattern
            }
            ModelPattern::Recover { body, .. } => {
                collect_nullable_deps(std::slice::from_ref(body), nullable_rules, deps);
            }
            ModelPattern::Until { pattern, .. } => {
                collect_nullable_deps(std::slice::from_ref(pattern), nullable_rules, deps);
            }
            ModelPattern::Count { pattern, .. } => {
                collect_nullable_deps(std::slice::from_ref(pattern), nullable_rules, deps);
                if !is_pattern_nullable_precise(pattern, nullable_rules) {
                    return;
                }
            }
            ModelPattern::LexicalScope(pattern, _) | ModelPattern::SpacedScope(pattern, _) => {
                collect_nullable_deps(std::slice::from_ref(pattern), nullable_rules, deps);
                if !is_pattern_nullable_precise(pattern, nullable_rules) {
                    return;
                }
            }
            ModelPattern::Lit { .. }
            | ModelPattern::Bracketed(..)
            | ModelPattern::Braced(..)
            | ModelPattern::Parenthesized(..)
            | ModelPattern::Fail { .. } => {
                return;
            }
            ModelPattern::Cut(_) | ModelPattern::Guard { .. } => {}
        }
    }
}

fn find_unused_rules(grammar: &GrammarDefinition) -> HashSet<String> {
    let mut used = HashSet::new();
    let mut queue = VecDeque::new();

    // Roots are:
    // 1. All rules visible outside the grammar (`pub`, `pub(crate)`, …)
    for rule in &grammar.rules {
        if !matches!(rule.vis, syn::Visibility::Inherited) {
            used.insert(rule.name.to_string());
            queue.push_back(rule.name.to_string());
        }
    }

    // Special case for "WS" - it's implicitly used by the backend
    for rule in &grammar.rules {
        if rule.name == "WS" && used.insert("WS".to_string()) {
            queue.push_back("WS".to_string());
        }
    }

    // 2. If no pub rules (and no WS), the first rule is the root.
    if used.is_empty() && !grammar.rules.is_empty() {
        let first = grammar.rules[0].name.to_string();
        used.insert(first.clone());
        queue.push_back(first);
    }

    let rule_map: HashMap<_, _> = grammar
        .rules
        .iter()
        .map(|r| (r.name.to_string(), r))
        .collect();

    while let Some(current_name) = queue.pop_front() {
        if let Some(rule) = rule_map.get(&current_name) {
            for variant in &rule.variants {
                collect_called_rules(&variant.pattern, &mut |callee| {
                    if used.insert(callee.clone()) {
                        queue.push_back(callee);
                    }
                });
            }
        }
    }

    grammar
        .rules
        .iter()
        .map(|r| r.name.to_string())
        .filter(|n| !used.contains(n))
        .collect()
}

fn collect_called_rules<F: FnMut(String)>(patterns: &[ModelPattern], cb: &mut F) {
    for p in patterns {
        match p {
            ModelPattern::RuleCall {
                rule_path, args, ..
            } => {
                // Check if it's a simple call
                if let Some(ident) = rule_path.get_ident() {
                    cb(ident.to_string());
                }
                for arg in args {
                    match arg {
                        Argument::Positional(p) | Argument::Named(_, p) => {
                            collect_called_rules(std::slice::from_ref(p), cb);
                        }
                        Argument::Value(..) => {}
                    }
                }
            }
            ModelPattern::Group { alts, .. } => {
                for (alt, _, _) in alts {
                    collect_called_rules(alt, cb);
                }
            }
            ModelPattern::Optional(inner, _)
            | ModelPattern::Repeat(inner, _)
            | ModelPattern::Plus(inner, _)
            | ModelPattern::SpanBinding(inner, _, _)
            | ModelPattern::Peek(inner, _, _)
            | ModelPattern::Not(inner, _)
            | ModelPattern::Until { pattern: inner, .. }
            | ModelPattern::Count { pattern: inner, .. }
            | ModelPattern::Bounded { pattern: inner, .. }
            | ModelPattern::LexicalScope(inner, _)
            | ModelPattern::SpacedScope(inner, _) => {
                collect_called_rules(std::slice::from_ref(inner), cb);
            }
            ModelPattern::Fold { pattern, sep, .. } => {
                collect_called_rules(std::slice::from_ref(pattern), cb);
                if let Some(sep) = sep {
                    collect_called_rules(std::slice::from_ref(sep), cb);
                }
            }
            ModelPattern::Recover { body, sync, .. } => {
                collect_called_rules(std::slice::from_ref(body), cb);
                collect_called_rules(std::slice::from_ref(sync), cb);
            }
            ModelPattern::Bracketed(inner, _)
            | ModelPattern::Braced(inner, _)
            | ModelPattern::Parenthesized(inner, _) => {
                collect_called_rules(inner, cb);
            }
            _ => {}
        }
    }
}

fn compute_first_sets_and_errors(
    grammar: &GrammarDefinition,
    nullable_rules: &HashSet<String>,
) -> (HashMap<String, HashSet<String>>, Vec<syn::Error>) {
    let mut first_sets: HashMap<String, HashSet<String>> = HashMap::new();
    let mut errors = Vec::new();

    for rule in &grammar.rules {
        first_sets.insert(rule.name.to_string(), HashSet::new());
    }

    // 1. Compute Nullable Fixpoint for FIRST sets
    let mut changed = true;
    while changed {
        changed = false;
        for rule in &grammar.rules {
            let name = rule.name.to_string();
            let mut current_first = first_sets.get(&name).cloned().unwrap_or_default();
            let start_len = current_first.len();

            for variant in &rule.variants {
                collect_first_from_sequence(
                    &variant.pattern,
                    &first_sets,
                    nullable_rules,
                    &mut current_first,
                );
            }

            if current_first.len() != start_len {
                first_sets.insert(name, current_first);
                changed = true;
            }
        }
    }

    // 2. Generate Shadowing Errors (Exact Duplicate and Prefix Shadowing)
    for rule in &grammar.rules {
        for (i, v1) in rule.variants.iter().enumerate() {
            // If an action returns an error, the parser backtracks to the
            // next alternative, so this one cannot shadow anything.
            if action_may_fail(&v1.action) {
                continue;
            }
            // Check against subsequent variants
            for (j, v2) in rule.variants.iter().enumerate().skip(i + 1) {
                // Determine span for error reporting
                let span = if let Some(first_pat) = v2.pattern.first() {
                    first_pat.span()
                } else {
                    rule.name.span()
                };

                if sequence_structure_eq(&v1.pattern, &v2.pattern) {
                    errors.push(syn::Error::new(
                        span,
                        format!(
                            "Rule '{}': Alternative {} and {} are identical. Alternative {} is dead code.",
                            rule.name,
                            i + 1,
                            j + 1,
                            j + 1
                        )
                    ));
                    continue; // No need to check prefix if identical
                }

                if sequence_is_prefix(&v1.pattern, &v2.pattern) {
                    errors.push(syn::Error::new(
                        span,
                        format!(
                            "Rule '{}': Alternative {} shadows Alternative {} (prefix). Swap the order for longest-match.",
                            rule.name,
                            i + 1,
                            j + 1
                        )
                    ));
                }
            }
        }
    }

    (first_sets, errors)
}

/// Whether an action can fail: it contains `return` or `?` anywhere.
/// Conservative - at worst a dead alternative goes unreported, but a
/// working grammar is never rejected.
fn action_may_fail(action: &TokenStream) -> bool {
    action.clone().into_iter().any(|token| match token {
        proc_macro2::TokenTree::Ident(word) => word == "return",
        proc_macro2::TokenTree::Punct(mark) => mark.as_char() == '?',
        proc_macro2::TokenTree::Group(inner) => action_may_fail(&inner.stream()),
        proc_macro2::TokenTree::Literal(_) => false,
    })
}

fn collect_first_from_sequence(
    patterns: &[ModelPattern],
    first_sets: &HashMap<String, HashSet<String>>,
    nullable_rules: &HashSet<String>,
    acc: &mut HashSet<String>,
) {
    for p in patterns {
        if !collect_first_from_pattern(p, first_sets, nullable_rules, acc) {
            return;
        }
    }
}

/// Adds the FIRST tokens of one pattern of a sequence to `acc`, and says
/// whether collection goes on to the next pattern (that is, whether the
/// pattern may match empty input).
fn collect_first_from_pattern(
    p: &ModelPattern,
    first_sets: &HashMap<String, HashSet<String>>,
    nullable_rules: &HashSet<String>,
    acc: &mut HashSet<String>,
) -> bool {
    // FIRST of a single inner pattern; `true` if it may match empty input.
    let inner_first = |inner: &ModelPattern, acc: &mut HashSet<String>| {
        collect_first_from_sequence(std::slice::from_ref(inner), first_sets, nullable_rules, acc);
        is_pattern_nullable_precise(inner, nullable_rules)
    };
    match p {
        ModelPattern::Lit {
            lit: Lit::Str(s), ..
        } => {
            acc.insert(format!("\"{}\"", s.value()));
            false
        }
        ModelPattern::Lit {
            lit: Lit::Char(c), ..
        } => {
            acc.insert(format!("'{}'", c.value()));
            false
        }
        ModelPattern::Lit { .. } => {
            acc.insert("LIT".to_string());
            false
        }
        ModelPattern::RuleCall { rule_path, .. } => {
            let name = rule_path.segments.last().unwrap().ident.to_string();
            if let Some(fs) = first_sets.get(&name) {
                acc.extend(fs.clone());
            } else {
                acc.insert(format!("<{}>", name));
            }
            nullable_rules.contains(&name)
        }
        ModelPattern::Group { alts, .. } => {
            let mut group_nullable = false;
            for (alt, _, _) in alts {
                collect_first_from_sequence(alt, first_sets, nullable_rules, acc);
                if is_sequence_nullable(alt, nullable_rules) {
                    group_nullable = true;
                }
            }
            group_nullable
        }
        ModelPattern::Bracketed(..) => {
            acc.insert("Bracket".to_string());
            false
        }
        ModelPattern::Braced(..) => {
            acc.insert("Brace".to_string());
            false
        }
        ModelPattern::Parenthesized(..) => {
            acc.insert("Paren".to_string());
            false
        }
        // Always continue, whatever the inner pattern's nullability.
        ModelPattern::Optional(inner, _)
        | ModelPattern::Repeat(inner, _)
        | ModelPattern::Peek(inner, _, _)
        | ModelPattern::Recover { body: inner, .. }
        | ModelPattern::Until { pattern: inner, .. } => {
            inner_first(inner, acc);
            true
        }
        ModelPattern::Plus(inner, _)
        | ModelPattern::SpanBinding(inner, _, _)
        | ModelPattern::Count { pattern: inner, .. }
        | ModelPattern::LexicalScope(inner, _)
        | ModelPattern::SpacedScope(inner, _) => inner_first(inner, acc),
        ModelPattern::Bounded { pattern, min, .. } | ModelPattern::Fold { pattern, min, .. } => {
            let nullable = inner_first(pattern, acc);
            *min == 0 || nullable
        }
        // Fail does not contribute tokens to FIRST set and stops execution.
        ModelPattern::Fail { .. } => false,
        // Not, and patterns that consume nothing.
        _ => true,
    }
}

// ==============================================================================
//  Shadowing / Dead Code Analysis Helpers
// ==============================================================================

fn peel(p: &ModelPattern) -> &ModelPattern {
    match p {
        ModelPattern::SpanBinding(inner, _, _) => peel(inner),
        _ => p,
    }
}

fn sequence_structure_eq(seq1: &[ModelPattern], seq2: &[ModelPattern]) -> bool {
    if seq1.len() != seq2.len() {
        return false;
    }
    seq1.iter()
        .zip(seq2.iter())
        .all(|(p1, p2)| pattern_structure_eq(p1, p2))
}

fn sequence_is_prefix(prefix: &[ModelPattern], full: &[ModelPattern]) -> bool {
    if prefix.len() >= full.len() {
        return false;
    }
    prefix
        .iter()
        .zip(full.iter())
        .all(|(p1, p2)| pattern_structure_eq(p1, p2))
}

fn arguments_structure_eq(args1: &[Argument], args2: &[Argument]) -> bool {
    if args1.len() != args2.len() {
        return false;
    }
    args1
        .iter()
        .zip(args2.iter())
        .all(|(a1, a2)| match (a1, a2) {
            (Argument::Positional(p1), Argument::Positional(p2)) => pattern_structure_eq(p1, p2),
            (Argument::Named(n1, p1), Argument::Named(n2, p2)) => {
                n1 == n2 && pattern_structure_eq(p1, p2)
            }
            (Argument::Value(n1, e1), Argument::Value(n2, e2)) => n1 == n2 && e1 == e2,
            _ => false,
        })
}

/// Whether two `until`s are the same: terminator, and option by kind and
/// value (ADR 31).
fn same_until(p1: &ModelPattern, p2: &ModelPattern) -> bool {
    let (
        ModelPattern::Until {
            pattern: t1,
            limit: l1,
            ..
        },
        ModelPattern::Until {
            pattern: t2,
            limit: l2,
            ..
        },
    ) = (p1, p2)
    else {
        return false;
    };
    let same_limit = match (l1, l2) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            a.kind == b.kind
                && a.value.to_token_stream().to_string() == b.value.to_token_stream().to_string()
        }
        _ => false,
    };
    same_limit && pattern_structure_eq(t1, t2)
}

/// Two `recover(…)` alike: a closure is the same only when written the same.
fn same_recover(p1: &ModelPattern, p2: &ModelPattern) -> bool {
    let (
        ModelPattern::Recover {
            body: b1,
            sync: s1,
            make: m1,
            ..
        },
        ModelPattern::Recover {
            body: b2,
            sync: s2,
            make: m2,
            ..
        },
    ) = (p1, p2)
    else {
        return false;
    };
    let written = |m: &Option<Box<syn::Expr>>| m.as_ref().map(|m| quote::quote!(#m).to_string());
    written(m1) == written(m2) && pattern_structure_eq(b1, b2) && pattern_structure_eq(s1, s2)
}

fn pattern_structure_eq(p1: &ModelPattern, p2: &ModelPattern) -> bool {
    let p1 = peel(p1);
    let p2 = peel(p2);

    match (p1, p2) {
        (ModelPattern::Cut(_), ModelPattern::Cut(_)) => true,
        (ModelPattern::Guard { cond: c1, .. }, ModelPattern::Guard { cond: c2, .. }) => c1 == c2,
        (ModelPattern::Lit { lit: l1, .. }, ModelPattern::Lit { lit: l2, .. }) => l1 == l2,
        (
            ModelPattern::RuleCall {
                rule_path: r1,
                args: a1,
                ..
            },
            ModelPattern::RuleCall {
                rule_path: r2,
                args: a2,
                ..
            },
        ) => r1 == r2 && arguments_structure_eq(a1, a2),
        (ModelPattern::Group { alts: g1, .. }, ModelPattern::Group { alts: g2, .. }) => {
            if g1.len() != g2.len() {
                return false;
            }
            g1.iter()
                .zip(g2.iter())
                .all(|((s1, _, _), (s2, _, _))| sequence_structure_eq(s1, s2))
        }
        (ModelPattern::Bracketed(inner1, _), ModelPattern::Bracketed(inner2, _))
        | (ModelPattern::Braced(inner1, _), ModelPattern::Braced(inner2, _))
        | (ModelPattern::Parenthesized(inner1, _), ModelPattern::Parenthesized(inner2, _)) => {
            sequence_structure_eq(inner1, inner2)
        }
        (ModelPattern::Optional(inner1, _), ModelPattern::Optional(inner2, _))
        | (ModelPattern::Repeat(inner1, _), ModelPattern::Repeat(inner2, _))
        | (ModelPattern::Plus(inner1, _), ModelPattern::Plus(inner2, _))
        | (ModelPattern::Peek(inner1, _, _), ModelPattern::Peek(inner2, _, _))
        | (ModelPattern::Not(inner1, _), ModelPattern::Not(inner2, _)) => {
            pattern_structure_eq(inner1, inner2)
        }
        (ModelPattern::Count { pattern: p1, .. }, ModelPattern::Count { pattern: p2, .. }) => {
            pattern_structure_eq(p1, p2)
        }
        (
            ModelPattern::Bounded {
                pattern: p1,
                min: min1,
                max: max1,
                dynamic: d1,
                ..
            },
            ModelPattern::Bounded {
                pattern: p2,
                min: min2,
                max: max2,
                dynamic: d2,
                ..
            },
        ) => {
            // Computed bounds are the same only when written the same.
            let written = |d: &Option<Box<crate::parser::DynBounds>>| {
                d.as_ref().map(|d| {
                    let max = match &d.max {
                        crate::parser::DynMax::Exact => "=".to_string(),
                        crate::parser::DynMax::Open => ",".to_string(),
                        crate::parser::DynMax::To(e) => quote::quote!(#e).to_string(),
                    };
                    let min = &d.min;
                    (quote::quote!(#min).to_string(), max)
                })
            };
            min1 == min2
                && max1 == max2
                && written(d1) == written(d2)
                && pattern_structure_eq(p1, p2)
        }
        (ModelPattern::Recover { .. }, ModelPattern::Recover { .. }) => same_recover(p1, p2),
        (ModelPattern::Until { .. }, ModelPattern::Until { .. }) => same_until(p1, p2),
        (ModelPattern::LexicalScope(p1, _), ModelPattern::LexicalScope(p2, _)) => {
            pattern_structure_eq(p1, p2)
        }
        (ModelPattern::SpacedScope(p1, _), ModelPattern::SpacedScope(p2, _)) => {
            pattern_structure_eq(p1, p2)
        }
        (ModelPattern::Fail { message: m1, .. }, ModelPattern::Fail { message: m2, .. }) => {
            // Compare error messages roughly (optional equality)
            match (m1, m2) {
                (Some(Lit::Str(s1)), Some(Lit::Str(s2))) => s1.value() == s2.value(),
                (None, None) => true,
                _ => false,
            }
        }
        _ => false,
    }
}

// -----------------------------------------------------------------------------
// Rules that are a literal
// -----------------------------------------------------------------------------

/// For every rule that matches nothing but literals, the literals it matches.
///
/// A terminator is *scanned* for (`memchr`) rather than tried at every
/// position when its match is a fixed string, and until this map existed a
/// rule of one's own never qualified - `until(";")` scanned and
/// `until(SEP)`, with `SEP -> () = ";"`, did not, at 2.7x the cost on
/// eight-character fields and 7.3x on forty-character ones. Under a `#[frame]`
/// it was not slow but rejected: the frame check could not see that the
/// terminator covered the boundary. Both sides read this map, so that the code
/// generator and the frame check cannot disagree about what a terminator is.
///
/// A rule qualifies when **every** variant is a single literal, or a group of
/// alternatives that are, or a call to another rule that qualifies. Chains
/// resolve; a cycle does not qualify.
///
/// **Only a lexical rule qualifies**, and that is not a detail. A syntactic
/// rule skips whitespace before its elements, so `sep -> () = ";"` matches
/// ` ;` as well - it begins where the whitespace begins, which is not where
/// the literal is. Scanning for `;` would stop in a different place, and under
/// a frame the whitespace could consume the boundary. Name the rule in
/// uppercase (`SEP`) to get the fast path.
pub fn literal_rules(grammar: &GrammarDefinition) -> HashMap<String, Vec<String>> {
    let by_name: HashMap<String, &Rule> = grammar
        .rules
        .iter()
        .map(|r| (r.name.to_string(), r))
        .collect();

    let mut out = HashMap::new();
    for rule in &grammar.rules {
        let mut visiting = HashSet::new();
        if let Some(lits) = rule_literals(rule, &by_name, &mut visiting) {
            out.insert(rule.name.to_string(), lits);
        }
    }
    out
}

fn rule_literals(
    rule: &Rule,
    by_name: &HashMap<String, &Rule>,
    visiting: &mut HashSet<String>,
) -> Option<Vec<String>> {
    // A syntactic rule begins with whitespace, so it is not its literal.
    if !rule.is_lexical || !rule.params.is_empty() {
        return None;
    }
    let name = rule.name.to_string();
    if !visiting.insert(name.clone()) {
        return None; // a cycle matches nothing fixed
    }

    let mut lits = Vec::new();
    let mut ok = true;
    for v in &rule.variants {
        let [single] = v.pattern.as_slice() else {
            ok = false;
            break;
        };
        if !collect_literals(single, by_name, visiting, &mut lits) {
            ok = false;
            break;
        }
    }

    visiting.remove(&name);
    (ok && !lits.is_empty()).then_some(lits)
}

fn collect_literals(
    p: &ModelPattern,
    by_name: &HashMap<String, &Rule>,
    visiting: &mut HashSet<String>,
    out: &mut Vec<String>,
) -> bool {
    match p {
        ModelPattern::Lit { lit, .. } => match lit {
            syn::Lit::Str(s) => {
                push_unique(out, s.value());
                true
            }
            syn::Lit::Char(c) => {
                push_unique(out, c.value().to_string());
                true
            }
            _ => false,
        },
        ModelPattern::RuleCall {
            rule_path,
            generics,
            args,
            ..
        } if generics.is_empty() && args.is_empty() => {
            let Some(name) = rule_path.segments.last().map(|s| s.ident.to_string()) else {
                return false;
            };
            let Some(target) = by_name.get(&name) else {
                return false; // a builtin or a hand-written parser
            };
            match rule_literals(target, by_name, visiting) {
                Some(lits) => {
                    for l in lits {
                        push_unique(out, l);
                    }
                    true
                }
                None => false,
            }
        }
        ModelPattern::Group { alts, .. } => alts.iter().all(|(seq, _, _)| match seq.as_slice() {
            [single] => collect_literals(single, by_name, visiting, out),
            _ => false,
        }),
        _ => false,
    }
}

fn push_unique(out: &mut Vec<String>, text: String) {
    if !out.contains(&text) {
        out.push(text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use syn::parse_quote;

    #[test]
    fn test_resolve_token_types_valid() {
        let kws = HashSet::new();
        let lit: syn::LitStr = parse_quote!("fn");
        let types = resolve_token_types(&lit, &kws).unwrap();
        assert_eq!(types.len(), 1);
    }

    fn grammar(input: proc_macro2::TokenStream) -> GrammarDefinition {
        let parsed: crate::parser::GrammarDefinition = syn::parse2(input).unwrap();
        parsed.into()
    }

    /// What a fold's `may_be_empty` reads: only a rule every match of which
    /// consumes input is in the set, and an unsure one is left out.
    #[test]
    fn consuming_rules_leave_out_every_rule_that_may_match_empty() {
        let g = grammar(quote::quote! {
            grammar test {
                #[frame(boundary = "\n")]
                rule ROW = name:until(";" | frame_end) ";" d:digit frame_end -> { (name, d) }
                rule WORD = "a" WORD | "b"
                rule SELF = SELF "a"?
                rule MAYBE = "a"?
                rule EMPTY = ""
                rule BUILTIN = digit
                rule TWO = ("a" | "b"){2}
                rule NONE = ("a" | "b"){0,2}
                rule THEN = MAYBE WORD
                rule OR_EMPTY = "a" | MAYBE
                rule LOOK = peek("a")
                rule item = "x"
                rule WRAP(item) = item
                rule WRAP_LIT(item) = item "x"
            }
        });
        let consuming = consuming_rules(&g);
        let mut names: Vec<&str> = consuming.iter().map(String::as_str).collect();
        names.sort_unstable();
        assert_eq!(names, ["ROW", "THEN", "TWO", "WORD", "WRAP_LIT", "item"]);
    }
}
