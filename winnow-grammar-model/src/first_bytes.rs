//! **Which byte an alternative can begin with**, so that the fast pass need
//! not try one that cannot match.
//!
//! A rule of several alternatives tries them in order, and each one that does
//! not apply costs a call, a whitespace skip and a failed comparison before the
//! next is tried. On a grammar with a keyword list or a twenty-way primary
//! expression that is most of the work: measured on Nikaia's own grammar, a
//! name was checked against some thirty keywords one call at a time. Knowing
//! the bytes an alternative can begin with turns each of those into one bit
//! test.
//!
//! **Sound or nothing.** A set is given only where every match of the
//! alternative begins at a byte, and that byte is in the set; where
//! that cannot be shown - something that can match nothing, a builtin whose
//! first byte is anything, a hand-written parser, a template, a cycle - there
//! is no set and the alternative is tried as before. A cut before
//! the first consuming element also means no set: there the alternative's
//! failure is a commitment, not a backtrack, and skipping it would turn one
//! into the other.
//!
//! **A rule's values do not change where it begins.** A rule with typed
//! parameters is called with values, not patterns (ADR 26 D2): they reach a
//! guard `if(…)`, a computed bound, an action or a further call's values, and
//! none of these makes the rule begin with another byte. So the call's values
//! are left out and the rule's set is the one of its own patterns. A bound
//! computed from a value counts as one that may be 0: the repetition may
//! match nothing, and the element after it decides as well. A template - a
//! rule whose parameter is a parser - is different: its patterns are the
//! call's, substituted, and it has no set of its own.
//!
//! **A capture begins where its pattern does.** `text(p)`, `bytes(p)`,
//! `intern(p)` and `dec<T>(p)` consume what `p` consumes and nothing besides,
//! so their set is `p`'s - several patterns read as a sequence.
//!
//! **What matches nothing says nothing.** `empty`, and a rule all of whose
//! alternatives consume nothing (Nikaia's `here`, `empty @ at`), are passed
//! over: the element after them decides.
//!
//! **`peek(p)` demands its byte (Nikaia #4572).** It consumes nothing, but it
//! matches only where `p` does, so the byte there is one `p` begins with,
//! whatever follows: `peek("#C") until("\n")` begins at `#`, though `until`
//! says nothing, and a cut after the `peek` comes too late to matter. Where
//! what follows is known, the byte is in both sets. `not(p)` says nothing:
//! `not("ab")` matches at an `a` too.
//!
//! Only the fast pass consults the sets (see `rt::first_byte`): an
//! alternative that was not tried contributes nothing to `expected one of: …`,
//! so the diagnosing pass tries them all, as it always has.

use crate::model::{GrammarDefinition, ModelPattern, Rule};
use std::collections::HashMap;

/// A set of bytes, one bit each.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct ByteSet(pub [u64; 4]);

impl ByteSet {
    pub fn insert(&mut self, b: u8) {
        self.0[(b >> 6) as usize] |= 1 << (b & 63);
    }

    pub fn insert_range(&mut self, lo: u8, hi: u8) {
        for b in lo..=hi {
            self.insert(b);
        }
    }

    pub fn union(&mut self, other: &ByteSet) {
        for (a, b) in self.0.iter_mut().zip(other.0) {
            *a |= b;
        }
    }

    pub fn intersect(&mut self, other: &ByteSet) {
        for (a, b) in self.0.iter_mut().zip(other.0) {
            *a &= b;
        }
    }

    pub fn contains(&self, b: u8) -> bool {
        self.0[(b >> 6) as usize] & (1 << (b & 63)) != 0
    }

    /// Every byte: a guard on this set would never refuse anything.
    pub fn is_full(&self) -> bool {
        self.0.iter().all(|w| *w == u64::MAX)
    }

    fn of(lo_hi: &[(u8, u8)]) -> ByteSet {
        let mut set = ByteSet::default();
        for &(lo, hi) in lo_hi {
            set.insert_range(lo, hi);
        }
        set
    }
}

/// What may stand at a position: one of these bytes, or the end of the input.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Next {
    bytes: ByteSet,
    end: bool,
}

impl Next {
    const NOTHING: Next = Next {
        bytes: ByteSet([0; 4]),
        end: false,
    };
    const ANYTHING: Next = Next {
        bytes: ByteSet([u64::MAX; 4]),
        end: true,
    };

    fn or(self, other: Next) -> Next {
        let mut bytes = self.bytes;
        bytes.union(&other.bytes);
        Next {
            bytes,
            end: self.end || other.end,
        }
    }

    fn and(self, other: Next) -> Next {
        let mut bytes = self.bytes;
        bytes.intersect(&other.bytes);
        Next {
            bytes,
            end: self.end && other.end,
        }
    }
}

/// What stands where an element, or a sequence, begins to match.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Start {
    /// Where it matches and consumes something.
    consuming: Next,
    /// Where it matches and consumes nothing: what comes after it begins at
    /// the same position. `NOTHING` if it always consumes.
    empty: Next,
}

impl Start {
    /// Nothing can be said.
    const UNKNOWN: Start = Start {
        consuming: Next::ANYTHING,
        empty: Next::ANYTHING,
    };
    /// It consumes nothing and says nothing.
    const TRANSPARENT: Start = Start {
        consuming: Next::NOTHING,
        empty: Next::ANYTHING,
    };
    /// It never matches: what the alternatives of a choice are joined to.
    const NEVER: Start = Start {
        consuming: Next::NOTHING,
        empty: Next::NOTHING,
    };

    /// Every match consumes a byte, and it is one of these.
    fn consumes(bytes: ByteSet) -> Start {
        Start {
            consuming: Next { bytes, end: false },
            empty: Next::NOTHING,
        }
    }

    /// Where it matches at all.
    fn any(self) -> Next {
        self.consuming.or(self.empty)
    }

    /// This, then `next`: `next` begins at the same position only where this
    /// consumed nothing, and there both must allow the byte.
    fn then(self, next: Start) -> Start {
        Start {
            consuming: self.consuming.or(self.empty.and(next.consuming)),
            empty: self.empty.and(next.empty),
        }
    }

    /// This or `other`, as the alternatives of a choice.
    fn or(self, other: Start) -> Start {
        Start {
            consuming: self.consuming.or(other.consuming),
            empty: self.empty.or(other.empty),
        }
    }

    /// This, or nothing at all.
    fn optional(self) -> Start {
        self.or(Start::TRANSPARENT)
    }

    /// `peek(this)`: it matches where this does, and consumes nothing.
    fn peeked(self) -> Start {
        Start {
            consuming: Next::NOTHING,
            empty: self.any(),
        }
    }
}

/// The first-byte sets of a grammar's alternatives.
pub struct FirstBytes<'g> {
    rules: HashMap<String, &'g Rule>,
    /// What each rule says, called where trivia has not been skipped yet and
    /// where it has.
    starts: HashMap<String, [Start; 2]>,
}

impl<'g> FirstBytes<'g> {
    /// Works out every rule. Each begins as unknown, and what a round finds
    /// is put in for the next one until nothing changes: every round's answer
    /// is sound, since it follows from sound ones. A rule that begins with
    /// itself stays unknown, unless a `peek` before the cycle says more; and
    /// the answer does not depend on the order of the rules.
    pub fn new(grammar: &'g GrammarDefinition) -> Self {
        let rules: HashMap<String, &'g Rule> = grammar
            .rules
            .iter()
            .map(|r| (r.name.to_string(), r))
            .collect();
        let starts = rules
            .keys()
            .map(|name| (name.clone(), [Start::UNKNOWN; 2]))
            .collect();
        let mut first = FirstBytes { rules, starts };
        loop {
            let mut changed = false;
            for r in &grammar.rules {
                let name = r.name.to_string();
                for trivia_skipped in [false, true] {
                    let found = first.rule(&name, trivia_skipped);
                    let known = first.starts.get_mut(&name).expect("every rule has a start");
                    let known = &mut known[usize::from(trivia_skipped)];
                    if *known != found {
                        *known = found;
                        changed = true;
                    }
                }
            }
            if !changed {
                return first;
            }
        }
    }

    /// The bytes an alternative can begin with, or `None` if it may begin
    /// with anything or match nothing at all.
    ///
    /// `trivia_skipped`: the alternative begins where a whitespace skip has
    /// just run - a syntactic rule's alternatives, whose skip is hoisted out of
    /// them. Only there does a syntactic rule called first begin at its own
    /// first token: anywhere else its skip may consume whitespace first.
    pub fn alternative(&self, pattern: &[ModelPattern], trivia_skipped: bool) -> Option<ByteSet> {
        let begins = self.sequence(pattern, trivia_skipped).any();
        (!begins.end && !begins.bytes.is_full()).then_some(begins.bytes)
    }

    fn sequence<'p>(
        &self,
        pattern: impl IntoIterator<Item = &'p ModelPattern>,
        trivia_skipped: bool,
    ) -> Start {
        let mut all = Start::TRANSPARENT;
        for p in pattern {
            // Nothing after an element that always consumes begins here.
            if all.empty == Next::NOTHING {
                break;
            }
            all = all.then(self.element(p, trivia_skipped));
        }
        all
    }

    fn element(&self, p: &ModelPattern, trivia_skipped: bool) -> Start {
        match p {
            ModelPattern::Lit { lit, .. } => match lit {
                syn::Lit::Str(s) => match s.value().as_bytes().first() {
                    Some(&b) => Start::consumes(ByteSet::of(&[(b, b)])),
                    None => Start::TRANSPARENT,
                },
                syn::Lit::Char(c) => {
                    let mut buf = [0u8; 4];
                    let b = c.value().encode_utf8(&mut buf).as_bytes()[0];
                    Start::consumes(ByteSet::of(&[(b, b)]))
                }
                syn::Lit::ByteStr(s) => match s.value().first() {
                    Some(&b) => Start::consumes(ByteSet::of(&[(b, b)])),
                    None => Start::TRANSPARENT,
                },
                syn::Lit::Byte(b) => Start::consumes(ByteSet::of(&[(b.value(), b.value())])),
                _ => Start::UNKNOWN,
            },
            ModelPattern::RuleCall {
                rule_path,
                generics,
                args,
                ..
            } => {
                let Some(name) = rule_path.get_ident().map(|i| i.to_string()) else {
                    return Start::UNKNOWN;
                };
                // The grammar's own rule under a builtin's name is that rule.
                if let Some(rule) = self.rules.get(&name) {
                    // Its values are left out: they do not change where it
                    // begins (see the module's head). A template's patterns
                    // are the call's arguments, and type arguments are left
                    // alone.
                    if !generics.is_empty() || is_template(rule) {
                        return Start::UNKNOWN;
                    }
                    return self.known(&name, trivia_skipped);
                }
                // `text(p)`, `bytes(p)`, `intern(p)` and `dec<T>(p)` consume
                // exactly what `p` consumes, from where `p` began (Nikaia
                // #3192, and see `frame.rs`): they begin where `p` does.
                // Several patterns are a sequence. Only `dec` takes a type
                // argument, and a type does not change where it begins.
                let captures = match name.as_str() {
                    "text" | "bytes" => !args.is_empty() && generics.is_empty(),
                    "dec" => !args.is_empty(),
                    "intern" => args.len() == 1 && generics.is_empty(),
                    _ => false,
                };
                if captures {
                    if args.iter().any(|a| a.pattern().is_none()) {
                        return Start::UNKNOWN;
                    }
                    let seq = args.iter().filter_map(|a| a.pattern());
                    return self.sequence(seq, trivia_skipped);
                }
                if !generics.is_empty() || !args.is_empty() {
                    return Start::UNKNOWN;
                }
                builtin(&name)
            }
            ModelPattern::Group { alts, .. } => {
                alts.iter().fold(Start::NEVER, |all, (seq, _, _)| {
                    all.or(self.sequence(seq, trivia_skipped))
                })
            }
            ModelPattern::Parenthesized(..) => Start::consumes(ByteSet::of(&[(b'(', b'(')])),
            ModelPattern::Bracketed(..) => Start::consumes(ByteSet::of(&[(b'[', b'[')])),
            ModelPattern::Braced(..) => Start::consumes(ByteSet::of(&[(b'{', b'{')])),
            ModelPattern::Optional(inner, _) | ModelPattern::Repeat(inner, _) => {
                self.element(inner, trivia_skipped).optional()
            }
            ModelPattern::Bounded { pattern, min, .. } if *min == 0 => {
                self.element(pattern, trivia_skipped).optional()
            }
            ModelPattern::Plus(inner, _) | ModelPattern::Bounded { pattern: inner, .. } => {
                self.element(inner, trivia_skipped)
            }
            ModelPattern::SpanBinding(inner, _, _) => self.element(inner, trivia_skipped),
            ModelPattern::Peek(inner, _, _) => self.element(inner, trivia_skipped).peeked(),
            // What `not` refuses is more than a byte (see the module's head);
            // leaving it out only makes the set larger.
            ModelPattern::Not(..) => Start::TRANSPARENT,
            // A guard consumes nothing either, and can only fail more.
            ModelPattern::Guard { .. } => Start::TRANSPARENT,
            // A cut before anything is consumed makes the alternative's failure
            // a commitment; `until`, `recover`, the scopes and the folds are
            // left alone.
            _ => Start::UNKNOWN,
        }
    }

    /// What is known so far of a call of the grammar's rule `name`.
    fn known(&self, name: &str, trivia_skipped: bool) -> Start {
        self.starts[name][usize::from(trivia_skipped)]
    }

    /// What a call of the grammar's rule `name` says about the first byte, by
    /// what is known of the rules it calls.
    fn rule(&self, name: &str, trivia_skipped: bool) -> Start {
        let rule = self.rules[name];
        // A syntactic rule skips whitespace first; only where that has already
        // happened does it begin at its first token. Anywhere else the skip
        // comes first: what the grammar's own `WS` begins with, if it says,
        // and then the rule at its first token.
        if !rule.is_lexical && !trivia_skipped {
            if !self.rules.contains_key("WS") {
                return Start::UNKNOWN;
            }
            let ws = self.known("WS", false).optional();
            return ws.then(self.known(name, true));
        }
        // Each alternative of a syntactic rule begins after its skip, whether
        // that is hoisted or made inside a single alternative. One that
        // consumes nothing, or may: the rule may too, and the element after
        // the call decides as well.
        let inner = trivia_skipped || !rule.is_lexical;
        rule.variants.iter().fold(Start::NEVER, |all, v| {
            all.or(self.sequence(&v.pattern, inner))
        })
    }
}

/// A rule whose parameter is a parser, which a call inlines with the call's
/// patterns in its place (`list<T>(item: Rule<T>)`, `list(item)`).
fn is_template(rule: &Rule) -> bool {
    rule.params.iter().any(|p| match &p.ty {
        None => true,
        Some(ty) => crate::parser::is_rule_type(ty),
    })
}

/// The builtins whose first byte is known, and `empty`, which consumes
/// nothing. Every other one - `any`, `eof`, the `*0` runs, the numbers with a
/// sign - says nothing.
fn builtin(name: &str) -> Start {
    // `raw_ident` is the ASCII class or a wide alphanumeric character, whose
    // first byte is a UTF-8 lead byte.
    let set = match name {
        "ident" | "raw_ident" => ByteSet::of(&[
            (b'0', b'9'),
            (b'a', b'z'),
            (b'A', b'Z'),
            (b'_', b'_'),
            (0x80, 0xFF),
        ]),
        "digit" | "digit1" => ByteSet::of(&[(b'0', b'9')]),
        "alpha1" => ByteSet::of(&[(b'a', b'z'), (b'A', b'Z')]),
        "hex_digit" | "hex_digit1" => ByteSet::of(&[(b'0', b'9'), (b'a', b'f'), (b'A', b'F')]),
        "oct_digit1" => ByteSet::of(&[(b'0', b'7')]),
        "binary_digit1" => ByteSet::of(&[(b'0', b'1')]),
        "space1" => ByteSet::of(&[(b'\t', b'\t'), (b' ', b' ')]),
        "multispace1" => ByteSet::of(&[(b'\t', b'\r'), (b' ', b' ')]),
        "string" => ByteSet::of(&[(b'"', b'"')]),
        "char" => ByteSet::of(&[(b'\'', b'\'')]),
        "empty" => return Start::TRANSPARENT,
        _ => return Start::UNKNOWN,
    };
    Start::consumes(set)
}

#[cfg(test)]
mod tests {
    use super::*;
    use quote::quote;

    fn grammar(input: proc_macro2::TokenStream) -> GrammarDefinition {
        let parsed: crate::parser::GrammarDefinition = syn::parse2(input).unwrap();
        parsed.into()
    }

    /// The sets of a rule's alternatives, as the generator asks for them.
    fn sets(g: &GrammarDefinition, rule: &str) -> Vec<Option<Vec<u8>>> {
        let first = FirstBytes::new(g);
        let rule = g.rules.iter().find(|r| r.name == rule).unwrap();
        rule.variants
            .iter()
            .map(|v| {
                first
                    .alternative(&v.pattern, !rule.is_lexical)
                    .map(|set| (0..=255u8).filter(|b| set.contains(*b)).collect())
            })
            .collect()
    }

    #[test]
    fn a_keyword_list_is_its_first_letters() {
        let g = grammar(quote! {
            grammar test {
                rule RESERVED = KW_AS | KW_FN | "if" not(ident)
                rule KW_AS = "as" not(ident)
                rule KW_FN = "fn" not(ident)
            }
        });
        assert_eq!(
            sets(&g, "RESERVED"),
            vec![Some(vec![b'a']), Some(vec![b'f']), Some(vec![b'i'])]
        );
    }

    #[test]
    fn what_can_match_nothing_or_anything_has_no_set() {
        let g = grammar(quote! {
            grammar test {
                rule A = "x"? "y" | "z"* | any | until(";") | "" | ident
            }
        });
        let ident: Vec<u8> = (0..=255u8)
            .filter(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b >= 0x80)
            .collect();
        assert_eq!(
            sets(&g, "A"),
            vec![Some(vec![b'x', b'y']), None, None, None, None, Some(ident)]
        );
    }

    #[test]
    fn a_syntactic_rule_counts_only_after_the_skip() {
        let g = grammar(quote! {
            grammar test {
                rule item = call | "x"
                rule call = "f" "(" ")"
                rule LEX = call | "x"
            }
        });
        // In a syntactic rule the skip is hoisted, so `call` begins at `f`;
        // in a lexical one, `call`'s own skip may consume a blank first.
        assert_eq!(sets(&g, "item"), vec![Some(vec![b'f']), Some(vec![b'x'])]);
        assert_eq!(sets(&g, "LEX"), vec![None, Some(vec![b'x'])]);
    }

    #[test]
    fn a_cut_before_the_first_byte_or_a_cycle_has_no_set() {
        let g = grammar(quote! {
            grammar test {
                rule A = => "x" | "y" => "z" | B
                rule B = B "b" | "c"
            }
        });
        assert_eq!(sets(&g, "A"), vec![None, Some(vec![b'y']), None]);
    }

    #[test]
    fn a_call_with_values_begins_where_the_rule_does() {
        // The probe of Nikaia #3232: a call with an argument, of a rule with a
        // parameter.
        let g = grammar(quote! {
            grammar test {
                rule A -> i64 = b:BrP(n = 1) -> { b } | "a" -> { 0 }
                rule BrP(n: i64) -> i64 = "[" -> { n }
                rule B -> i64 = v:Val(lim = 2) -> { v } | "b" -> { 0 }
                rule Val(lim: i64) -> i64 = if(lim > 0) "(" -> { lim } | "#" -> { 0 }
            }
        });
        assert_eq!(sets(&g, "A"), vec![Some(vec![b'[']), Some(vec![b'a'])]);
        assert_eq!(
            sets(&g, "B"),
            vec![Some(vec![b'#', b'(']), Some(vec![b'b'])]
        );
    }

    #[test]
    fn a_bound_from_a_value_may_be_zero() {
        // `"a"{n}` with `n = 0` matches nothing: what follows decides as well,
        // and a rule that is nothing but it has no set.
        let g = grammar(quote! {
            grammar test {
                rule A = Rep(n = 0) | Only(n = 0) "z" | "q"
                rule Rep(n: usize) = "a"{n} "b"
                rule Only(n: usize) = "a"{n}
            }
        });
        assert_eq!(
            sets(&g, "A"),
            vec![
                Some(vec![b'a', b'b']),
                Some(vec![b'a', b'z']),
                Some(vec![b'q'])
            ]
        );
    }

    #[test]
    fn a_template_and_type_arguments_have_no_set() {
        let g = grammar(quote! {
            grammar test {
                rule top -> Vec<()> =
                    l:list(item = "x") -> { l }
                  | l:Plain<u8>() -> { l }
                  | "y" -> { vec![] }
                rule list<T>(item: Rule<T>) -> Vec<T> = "[" v:item* "]" -> { v }
                rule Plain<T>() -> Vec<T> = "<" ">" -> { vec![] }
            }
        });
        assert_eq!(sets(&g, "top"), vec![None, None, Some(vec![b'y'])]);
    }

    #[test]
    fn a_capture_begins_where_its_pattern_does() {
        // The probe of Nikaia #3192: yaml's `Tag` is `s:text(TagForm)`, so
        // its properties' arm was tried before every node.
        let g = grammar(quote! {
            grammar test {
                rule Props = t:text(TagForm) "x" | n:intern(Anchor) | b:text(Flow) | "z"
                rule TagForm = "!<" ">" | "!"
                rule Anchor = "&" "a"
                rule Flow = "[" | "{"
                rule Open = t:text(MaybeA) "b" | t:text(any) | "c"
                rule MaybeA = "a"?
                rule Num = n:dec<u32>(digit{1,3}) | n:dec("+" digit1) | n:text(cut "q") | "z"
            }
        });
        assert_eq!(
            sets(&g, "Props"),
            vec![
                Some(vec![b'!']),
                Some(vec![b'&']),
                Some(vec![b'[', b'{']),
                Some(vec![b'z'])
            ]
        );
        // What its pattern may skip or says nothing of, the capture says too.
        assert_eq!(
            sets(&g, "Open"),
            vec![Some(vec![b'a', b'b']), None, Some(vec![b'c'])]
        );
        // `dec`, with its type or without, and several patterns as a
        // sequence; a cut inside the capture still means no set.
        assert_eq!(
            sets(&g, "Num"),
            vec![
                Some((b'0'..=b'9').collect()),
                Some(vec![b'+']),
                None,
                Some(vec![b'z'])
            ]
        );
    }

    #[test]
    fn what_matches_nothing_is_passed_over() {
        // Nikaia's `here`, and `empty` itself: the element after them decides.
        let g = grammar(quote! {
            grammar test {
                rule top = a:here "[" | empty "{" | Here2 "(" | here
                rule LEX = a:here "<" | ">"
                rule here -> usize = empty @ at -> { 0 }
                rule Here2 = empty | peek("(")
            }
        });
        assert_eq!(
            sets(&g, "top"),
            vec![Some(vec![b'[']), Some(vec![b'{']), Some(vec![b'(']), None]
        );
        // In a lexical rule a syntactic `here` skips whitespace first; without
        // a `WS` of the grammar's own there is nothing to say of that skip.
        assert_eq!(sets(&g, "LEX"), vec![None, Some(vec![b'>'])]);
    }

    #[test]
    fn a_syntactic_rule_in_a_lexical_one_begins_with_the_grammars_ws() {
        let g = grammar(quote! {
            grammar test {
                rule WS = ""
                rule LEX = a:here "<" | call | ">"
                rule here -> usize = empty @ at -> { 0 }
                rule call = "f" "(" ")"
            }
        });
        assert_eq!(
            sets(&g, "LEX"),
            vec![Some(vec![b'<']), Some(vec![b'f']), Some(vec![b'>'])]
        );
        let g = grammar(quote! {
            grammar test {
                rule WS = (" " | "\n")*
                rule LEX = call | ">"
                rule call = "f" "(" ")"
            }
        });
        assert_eq!(
            sets(&g, "LEX"),
            vec![Some(vec![b'\n', b' ', b'f']), Some(vec![b'>'])]
        );
    }

    #[test]
    fn a_lookahead_demands_its_byte() {
        // The probe of Nikaia #4572: `until` says nothing, the `peek` does.
        let g = grammar(quote! {
            grammar test {
                rule B = peek("#C") h:bytes(until("\n")) => "\n" | "#" "x" | until("\n")
                rule Both = peek(ident) "if" | peek(("a" | "b")) C | peek("(") "x"? | "z"
                rule C = "b" | "c"
                rule Alone = peek(";") | "q"
                rule Cut = peek("a") => any | n:peek(digit) any | "z"
            }
        });
        assert_eq!(
            sets(&g, "B"),
            vec![Some(vec![b'#']), Some(vec![b'#']), None]
        );
        assert_eq!(
            sets(&g, "Both"),
            vec![
                Some(vec![b'i']),
                Some(vec![b'b']),
                Some(vec![b'(']),
                Some(vec![b'z'])
            ]
        );
        assert_eq!(sets(&g, "Alone"), vec![Some(vec![b';']), Some(vec![b'q'])]);
        assert_eq!(
            sets(&g, "Cut"),
            vec![
                Some(vec![b'a']),
                Some((b'0'..=b'9').collect()),
                Some(vec![b'z'])
            ]
        );
    }

    #[test]
    fn a_lookahead_that_was_not_reached_demands_nothing() {
        // Only where what stands before it consumed nothing does the
        // `peek` look at the first byte; and one that says nothing of its
        // byte, or a `not`, leaves the choice to what follows.
        let g = grammar(quote! {
            grammar test {
                rule A = ("a" | peek("b")) any | "x"? peek("y") any | any peek("y") | (peek("c") | empty) "d"
                rule Open = peek(any) any | peek("a"?) any | peek(until(";")) "e" | not("a") any | not("a") "a"
            }
        });
        assert_eq!(
            sets(&g, "A"),
            vec![
                Some(vec![b'a', b'b']),
                Some(vec![b'x', b'y']),
                None,
                Some(vec![b'd'])
            ]
        );
        assert_eq!(
            sets(&g, "Open"),
            vec![None, None, Some(vec![b'e']), None, Some(vec![b'a'])]
        );
    }

    #[test]
    fn a_byte_string_begins_with_its_first_byte() {
        let g = grammar(quote! {
            grammar test {
                rule A = b"\xff\xfe" any | peek(b"\x1f\x8b") any | b"" "c" | b""
            }
        });
        assert_eq!(
            sets(&g, "A"),
            vec![Some(vec![0xff]), Some(vec![0x1f]), Some(vec![b'c']), None]
        );
    }

    #[test]
    fn a_lookahead_before_a_cycle_says_the_same_in_every_order() {
        // `A` begins with `B` and `B` with `A`, at the same position.
        let one = grammar(quote! {
            grammar test {
                rule A = peek(("a" | "b")) B | "q"
                rule B = A | "x"
                rule L = L "b" | "c"
            }
        });
        let other = grammar(quote! {
            grammar test {
                rule L = L "b" | "c"
                rule B = A | "x"
                rule A = peek(("a" | "b")) B | "q"
            }
        });
        for g in [one, other] {
            assert_eq!(
                sets(&g, "A"),
                vec![Some(vec![b'a', b'b']), Some(vec![b'q'])]
            );
            assert_eq!(
                sets(&g, "B"),
                vec![Some(vec![b'a', b'b', b'q']), Some(vec![b'x'])]
            );
            assert_eq!(sets(&g, "L"), vec![None, Some(vec![b'c'])]);
        }
    }
}
