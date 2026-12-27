//! **Which failures a `recover(…)` has to tell apart** (Nikaia #1216).
//!
//! A cut `=>` inside `recover(body, sync)` commits within the body: its
//! failure is recovered from. An action that returns `ErrMode::Cut` itself
//! refuses what was matched, and ends the parse. Both arrive as the same
//! `ErrMode::Cut`, so where both can come, the cut of a `=>` has to say that
//! it is one (`rt::cut`) - and every element behind a cut pays for that note,
//! though it is made on the failing path alone.
//!
//! So it is made only where it is read. An action leaves its rule early by
//! `return` or `?`, which its tokens show, or by a macro, which may hide
//! either. Where nothing the body reaches can, every cut failure is a `=>`'s,
//! the elements are winnow's `cut_err` as in any other grammar, and `recover`
//! catches them all. A parser the grammar does not define is no source of a
//! cut: whatever it fails with arrives as a backtrack. A byte that is not
//! UTF-8 is one, and says so where it is found (`rt::bytes::invalid_utf8`).

use crate::frame::{collect_calls_in, holds, reached_rules};
use crate::model::{Argument, GrammarDefinition, ModelPattern, Rule};
use crate::parser::DynMax;
use proc_macro2::{TokenStream, TokenTree};
use quote::ToTokens;
use std::collections::HashSet;

/// The rules whose cuts must say that they are one: those a `recover(…)`
/// reaches that [`tells_apart`], and the rule that writes it.
///
/// A rule with parameters is generated into the rules that call it, with what
/// they hand it in place: what a `recover(…)` there reaches is not to be read
/// off the rule, so every cut is noted, if anything may leave early at all.
pub fn noted_rules(grammar: &GrammarDefinition) -> HashSet<String> {
    let recovers = |p: &ModelPattern| matches!(p, ModelPattern::Recover { .. });
    let in_template = grammar
        .rules
        .iter()
        .filter(|r| !r.params.is_empty())
        .flat_map(|r| &r.variants)
        .any(|v| v.pattern.iter().any(|p| holds(p, &recovers)));
    if in_template && grammar.rules.iter().any(rule_may_leave) {
        return names(grammar);
    }
    let noted = std::cell::RefCell::new(HashSet::new());
    for rule in &grammar.rules {
        for p in rule.variants.iter().flat_map(|v| &v.pattern) {
            holds(p, &|p| {
                if let ModelPattern::Recover { body, .. } = p {
                    if cuts(grammar, body) && tells_apart(grammar, body) {
                        let mut noted = noted.borrow_mut();
                        noted.insert(rule.name.to_string());
                        noted.extend(reached(grammar, body));
                    }
                }
                false
            });
        }
    }
    noted.into_inner()
}

/// Whether an action or another Rust expression that `body`, the body of a
/// `recover(…)`, reaches may end the parse with a cut of its own.
pub fn tells_apart(grammar: &GrammarDefinition, body: &ModelPattern) -> bool {
    if holds(body, &leaves_early) {
        return true;
    }
    let reached = reached(grammar, body);
    grammar
        .rules
        .iter()
        .any(|r| reached.contains(&r.name.to_string()) && rule_may_leave(r))
}

fn rule_may_leave(rule: &Rule) -> bool {
    rule.variants
        .iter()
        .any(|v| may_leave(v.action.clone()) || v.pattern.iter().any(|p| holds(p, &leaves_early)))
}

fn names(grammar: &GrammarDefinition) -> HashSet<String> {
    grammar.rules.iter().map(|r| r.name.to_string()).collect()
}

/// Whether a `recover(…)` of the grammar makes a value of what failed: its
/// third argument (Nikaia #5074).
pub fn makes_values(grammar: &GrammarDefinition) -> bool {
    let makes = |p: &ModelPattern| matches!(p, ModelPattern::Recover { make: Some(_), .. });
    grammar
        .rules
        .iter()
        .flat_map(|r| &r.variants)
        .any(|v| v.pattern.iter().any(|p| holds(p, &makes)))
}

/// Whether there is a cut `=>` in what `body`, the body of a `recover(…)`,
/// reaches.
pub fn cuts(grammar: &GrammarDefinition, body: &ModelPattern) -> bool {
    let cut = |p: &ModelPattern| matches!(p, ModelPattern::Cut(_));
    let reached = reached(grammar, body);
    holds(body, &cut)
        || grammar
            .rules
            .iter()
            .filter(|r| reached.contains(&r.name.to_string()))
            .flat_map(|r| &r.variants)
            .any(|v| v.pattern.iter().any(|p| holds(p, &cut)))
}

/// The rules `body` reaches, the grammar's own `WS` among them.
fn reached(grammar: &GrammarDefinition, body: &ModelPattern) -> HashSet<String> {
    let names = names(grammar);
    let mut calls = Vec::new();
    collect_calls_in(body, &names, &mut calls);
    if names.contains("WS") {
        calls.push("WS".to_string());
    }
    reached_rules(grammar, calls.iter().map(String::as_str))
}

/// Does `p` itself hold an expression that may leave the rule early?
fn leaves_early(p: &ModelPattern) -> bool {
    let may = |e: &syn::Expr| may_leave(e.to_token_stream());
    match p {
        ModelPattern::RuleCall { args, .. } => args.iter().any(|a| match a {
            Argument::Value(_, e) => may(e),
            Argument::Positional(_) | Argument::Named(..) => false,
        }),
        ModelPattern::Group { alts, .. } => alts
            .iter()
            .any(|(_, action, _)| action.clone().is_some_and(may_leave)),
        ModelPattern::Bounded { dynamic, .. } => dynamic.as_deref().is_some_and(|d| {
            may(&d.min)
                || match &d.max {
                    DynMax::To(e) => may(e),
                    DynMax::Exact | DynMax::Open => false,
                }
        }),
        ModelPattern::Until { limit, .. } => limit.as_ref().is_some_and(|l| may(&l.value)),
        ModelPattern::Fold {
            init,
            step,
            merge,
            computed,
            ..
        } => {
            may(init)
                || may(step)
                || merge.as_deref().is_some_and(may)
                || computed
                    .iter()
                    .flat_map(|c| c.min.iter().chain(&c.max))
                    .any(may)
        }
        ModelPattern::Guard { cond, .. } => may(cond),
        ModelPattern::Recover { make, .. } => make.as_deref().is_some_and(may),
        _ => false,
    }
}

/// The macros of the standard library an action commonly writes: none leaves
/// the function it stands in, and what they are given is looked at like the
/// rest.
const PLAIN_MACROS: &[&str] = &[
    "assert",
    "assert_eq",
    "assert_ne",
    "debug_assert",
    "debug_assert_eq",
    "debug_assert_ne",
    "eprintln",
    "format",
    "matches",
    "panic",
    "println",
    "unreachable",
    "vec",
];

/// May this Rust leave the function it stands in - by `return`, by `?`, or by
/// a macro that is not known to do neither?
fn may_leave(code: TokenStream) -> bool {
    let tokens: Vec<TokenTree> = code.into_iter().collect();
    tokens.iter().enumerate().any(|(k, t)| match t {
        TokenTree::Ident(i) => {
            let called = matches!(tokens.get(k + 1), Some(TokenTree::Punct(p)) if p.as_char() == '!')
                && matches!(tokens.get(k + 2), Some(TokenTree::Group(_)));
            i == "return" || (called && !PLAIN_MACROS.iter().any(|m| i == m))
        }
        TokenTree::Punct(p) => p.as_char() == '?',
        TokenTree::Group(g) => may_leave(g.stream()),
        TokenTree::Literal(_) => false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use quote::quote;

    fn noted(input: TokenStream) -> Vec<String> {
        let parsed: crate::parser::GrammarDefinition = syn::parse2(input).unwrap();
        let mut rules: Vec<String> = noted_rules(&parsed.into()).into_iter().collect();
        rules.sort();
        rules
    }

    #[test]
    fn an_action_that_cannot_leave_needs_no_note() {
        assert!(noted(quote! {
            grammar test {
                rule file = recover(stmt, ";")*
                // No cut to tell from the action's.
                rule plain = recover(other, ";")*
                rule stmt -> String = "let" => n:u32 (x:u32 -> { vec![x] })? if(n > 3)
                    -> { let s = format!("{n}"); s }
                rule other -> u32 = "x" n:u32 -> { return Err(cut(n)); }
            }
        })
        .is_empty());
    }

    #[test]
    fn a_closure_of_a_recover_that_may_leave_counts() {
        // As an action does: the inner closure for the outer `recover`, not
        // for its own, whose body it is not in.
        let rules = |make: TokenStream| {
            noted(quote! {
                grammar test {
                    rule file = recover(block, "}")*
                    rule block = "{" => recover(stmt, ";", #make)* "}"
                    rule stmt -> u32 = "let" => n:u32 -> { n }
                }
            })
        };
        assert!(rules(quote! { |e, _| e.offset as u32 }).is_empty());
        assert_eq!(
            rules(quote! { |e, _| { if e.offset > 3 { return 0; } 1 } }),
            ["block", "file", "stmt"]
        );
    }

    #[test]
    fn whatever_may_leave_is_noted_with_all_the_recover_reaches() {
        let stmt = ["file", "name", "stmt"];
        for action in [
            quote! { { return Err(cut(n)); } },
            quote! { { check(n)? } },
            quote! { { if n > 3 { bail!("no") } n } },
            quote! { { vec![check(n)?] } },
        ] {
            let rules = noted(quote! {
                grammar test {
                    rule file = recover(stmt, ";")*
                    rule stmt = "let" => name
                    rule name -> u32 = n:u32 -> #action
                    rule other = "x" => u32
                }
            });
            assert_eq!(rules, stmt, "{action}");
        }
        // Through a rule's parameter, all are.
        assert_eq!(
            noted(quote! {
                grammar test {
                    rule file = skipping(item = stmt)
                    rule skipping(item) = recover(item, ";")*
                    rule stmt = "a" => n:u32 -> { check(n)? }
                }
            }),
            ["file", "skipping", "stmt"]
        );
        // In the body itself, and through the grammar's `WS`.
        assert_eq!(
            noted(quote! {
                grammar test {
                    rule file = recover(("a" => n:u32 -> { check(n)? }), ";")*
                }
            }),
            ["file"]
        );
        assert_eq!(
            noted(quote! {
                grammar test {
                    rule WS -> () = " "* -> { check()? }
                    rule file = recover(stmt, ";")*
                    rule stmt = "a" => "b"
                }
            }),
            ["WS", "file", "stmt"]
        );
    }
}
