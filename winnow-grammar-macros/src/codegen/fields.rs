//! A run of fields fused into one scan (Nikaia #4532).
//!
//! `F "\t" F "\t" F "\t"`, with `F = until("\t" | "\n" | eof)`, is three
//! scans, three literals and, in a stream, six edges: each `until` starts a
//! search of its own over a field of a few bytes. Where the until's value is
//! not used and the literal after it is one of the single bytes it stops at,
//! the run is one call of `rt::fields`, which counts the separators with the
//! set's searcher (ADR 24 §12b) and stops early at any other byte of the set
//! or at the end. A run that does not hold all its fields is parsed on as
//! written, from the start of the field the scan stopped in: it fails where
//! and how the unfused run does, because it *is* the unfused run there.
//!
//! In a stream (ADR 27 §3) the run is one edge. A field the scan consumed
//! lies before the position the run, or the unfused rest of it, ends at, so
//! whatever its own edge would have noted, the run's edge notes too: an
//! `rt::edge` around the run notes a success within `k` bytes of the end,
//! and a scan that reached the end of the window stopped short of `n`
//! fields, so the unfused rest parses the last field and its edge notes it.

use super::Codegen;
use proc_macro2::{Span, TokenStream};
use quote::quote_spanned;
use winnow_grammar_model::model::ModelPattern;

/// What makes a field and its separator one unit of a run: the bytes the
/// field's `until` stops at, sorted, and the separator. Two units with the
/// same key consume the same bytes wherever the scan finds them - a field it
/// consumed ends at `sep` and holds none of `stops` - whatever rule or
/// inline `until` writes them, so they may share a scan.
#[derive(PartialEq, Eq)]
struct FieldUnit {
    stops: Vec<u8>,
    sep: u8,
}

impl Codegen<'_> {
    /// The bytes a field stops at: `until(S)` with nothing bound, or a call
    /// of a rule of the grammar whose one alternative is that and whose
    /// action is empty, when every needle of `S` is one byte and there are
    /// two or three of them - what `rt::FindBytes2` / `rt::FindBytes3`
    /// search. `line_ending` stops at `\n`: a field the scan consumes ends at
    /// the separator, and a `\r` before it is no line ending.
    fn field_stops(&self, p: &ModelPattern) -> Option<Vec<u8>> {
        match p {
            ModelPattern::Until {
                binding: None,
                pattern,
                limit: None,
                ..
            } => self.stops_of(pattern),
            ModelPattern::RuleCall {
                binding: None,
                rule_path,
                generics,
                args,
                ..
            } if generics.is_empty() && args.is_empty() => {
                let name = rule_path.get_ident()?.to_string();
                if !self.user_rules.contains(&name) {
                    return None;
                }
                let rule = self.grammar.rules.iter().find(|r| r.name == name)?;
                let [variant] = rule.variants.as_slice() else {
                    return None;
                };
                let empty_action = match syn::parse2::<syn::Block>(variant.action.clone()) {
                    Ok(block) => block.stmts.is_empty(),
                    Err(_) => variant.action.is_empty(),
                };
                // Only a plain rule is looked through. (A `#[frame]` or
                // `#[stream]` rule cannot be a bare `until` today; an
                // attribute added later is not looked through unseen.)
                if !rule.params.is_empty()
                    || !rule.generics.params.is_empty()
                    || rule.label.is_some()
                    || variant.label.is_some()
                    || variant.with_span
                    || !empty_action
                    || rule.attrs.iter().any(|a| !a.path().is_ident("doc"))
                {
                    return None;
                }
                let [
                    ModelPattern::Until {
                        binding: None,
                        pattern,
                        limit: None,
                        ..
                    },
                ] = variant.pattern.as_slice()
                else {
                    return None;
                };
                // A `frame_end` in the rule is the rule's boundary, which the
                // frame check resolves per rule: resolved here as the rule's
                // own code resolves it, not as the caller's.
                let own = self.frames.boundary_for(&name).map(str::to_owned);
                let caller = self.current_boundary.replace(own);
                let stops = self.stops_of(pattern);
                *self.current_boundary.borrow_mut() = caller;
                stops
            }
            _ => None,
        }
    }

    /// The bytes of a scan set of two or three single bytes, sorted.
    fn stops_of(&self, terminator: &ModelPattern) -> Option<Vec<u8>> {
        let set = self.scan_terminator(terminator)?;
        if set.class.is_some()
            || !(2..=3).contains(&set.needles())
            || set.lits.iter().any(|l| l.len() != 1)
        {
            return None;
        }
        let mut stops: Vec<u8> = set.lits.iter().map(|l| l.as_bytes()[0]).collect();
        if set.line_ending && !stops.contains(&b'\n') {
            stops.push(b'\n');
        }
        stops.sort_unstable();
        stops.dedup();
        (2..=3).contains(&stops.len()).then_some(stops)
    }

    /// The separator after a field that stops at `stops`: an unbound
    /// literal of one byte that is one of them.
    fn field_sep(stops: &[u8], p: &ModelPattern) -> Option<u8> {
        let ModelPattern::Lit {
            binding: None, lit, ..
        } = p
        else {
            return None;
        };
        let text = match lit {
            syn::Lit::Str(s) => s.value(),
            syn::Lit::Char(c) => c.value().to_string(),
            _ => return None,
        };
        match text.as_bytes() {
            [b] if stops.contains(b) => Some(*b),
            _ => None,
        }
    }

    /// The unit at `patterns[i..]`: a field and its separator.
    fn field_unit(&self, patterns: &[ModelPattern], i: usize) -> Option<FieldUnit> {
        let stops = self.field_stops(patterns.get(i)?)?;
        let sep = Self::field_sep(&stops, patterns.get(i + 1)?)?;
        Some(FieldUnit { stops, sep })
    }

    /// How many fields a run fused at `patterns[at..]` holds: at least two
    /// pairs of a field and its separator, all stopping at the same bytes
    /// and ended by the same one. `None` where there is no such run, and in
    /// a syntactic sequence, whose whitespace skips between the elements
    /// the scan would pass over.
    pub(super) fn field_run(
        &self,
        patterns: &[ModelPattern],
        at: usize,
        is_lexical: bool,
    ) -> Option<usize> {
        if !is_lexical {
            return None;
        }
        let first = self.field_unit(patterns, at)?;
        let mut n = 1;
        while self
            .field_unit(patterns, at + 2 * n)
            .is_some_and(|u| u == first)
        {
            n += 1;
        }
        (n >= 2).then_some(n)
    }

    /// The statements of a run of `n` fields at `patterns[at..]`, as
    /// [`field_run`](Self::field_run) found it: the fused scan, then the
    /// pairs as written for the fields it did not find - in a loop where
    /// they are all the same, one by one where they are not.
    pub(super) fn field_run_steps(
        &self,
        patterns: &[ModelPattern],
        at: usize,
        n: usize,
        in_cut: bool,
    ) -> TokenStream {
        let span = Span::mixed_site();
        let input = &self.input_ident;
        let rts = self.rts();
        let FieldUnit { stops, sep } = self.field_unit(patterns, at).expect("a field run");
        let find = if stops.len() == 2 {
            quote_spanned! {span=> ::winnow_grammar::rt::FindBytes2 }
        } else {
            quote_spanned! {span=> ::winnow_grammar::rt::FindBytes3 }
        };
        let scan = quote_spanned! {span=>
            {
                static FIND: #find = #find::new(#(#stops),*);
                #rts::fields(&FIND, #sep, #n)
            }
        };
        let scan = self.edge(scan, None);
        let found = quote::format_ident!("__wg_fields", span = span);
        let units: Vec<TokenStream> = (0..n)
            .map(|k| {
                let field = self.generate_step(&patterns[at + 2 * k], in_cut, true);
                let sep = self.generate_step(&patterns[at + 2 * k + 1], in_cut, true);
                quote_spanned! {span=> #field #sep }
            })
            .collect();
        let first = units[0].to_string();
        let rest = if units.iter().all(|u| u.to_string() == first) {
            let unit = &units[0];
            quote_spanned! {span=>
                for _ in #found..#n {
                    #unit
                }
            }
        } else {
            // Unit `k` is still to be parsed where fewer than `k + 1` were
            // found.
            let ifs = units.iter().enumerate().map(|(k, unit)| {
                let after = k + 1;
                quote_spanned! {span=> if #found < #after { #unit } }
            });
            quote_spanned! {span=> #(#ifs)* }
        };
        quote_spanned! {span=>
            let #found: usize = #scan.parse_next(#input)?;
            #rest
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Codegen;
    use quote::quote;
    use winnow_grammar_model::parse_grammar;

    /// How many fields the run at the start of rule `R`'s pattern holds,
    /// in the grammar of `rules`.
    fn run_in(rules: proc_macro2::TokenStream) -> Option<usize> {
        run_of("R", rules)
    }

    /// [`run_in`] for the rule `name`.
    fn run_of(name: &str, rules: proc_macro2::TokenStream) -> Option<usize> {
        let parsed = parse_grammar::<crate::WinnowBackend>(quote! {
            grammar G { #rules }
        })
        .unwrap();
        let cg = Codegen::new(&parsed.grammar, parsed.frames, parsed.streams);
        let rule = parsed
            .grammar
            .rules
            .iter()
            .find(|r| r.name == name)
            .unwrap();
        cg.field_run(&rule.variants[0].pattern, 0, rule.is_lexical)
    }

    #[test]
    fn a_run_of_the_same_field_is_fused() {
        let n = run_in(quote! {
            R -> () = F "\t" F "\t" F "\t" "x" -> { }
            rule F = until("\t" | "\n" | eof) -> { }
        });
        assert_eq!(n, Some(3));
    }

    /// Fields written differently that stop at the same bytes share the
    /// scan: an inline `until`, two rules, the needles in another order,
    /// `line_ending` for `\n`.
    #[test]
    fn fields_that_stop_at_the_same_bytes_are_one_run() {
        let n = run_in(quote! {
            R -> () = F "\t" until("\n" | "\t") "\t" G "\t" E "\t" -> { }
            rule F = until("\t" | "\n" | eof) -> { }
            rule G = until("\n" | "\t") -> { }
            rule E = until("\t" | line_ending) -> { }
        });
        assert_eq!(n, Some(4));
    }

    #[test]
    fn a_run_ends_where_the_stops_or_the_separator_change() {
        let rules = quote! {
            rule F = until("\t" | "\n") -> { }
            rule S = until(";" | "\n") -> { }
        };
        // Another separator.
        assert_eq!(
            run_in(quote! { R -> () = F "\t" F "\n" -> { } #rules }),
            None
        );
        // Another set of stops.
        assert_eq!(
            run_in(quote! { R -> () = F "\t" S "\t" -> { } #rules }),
            None
        );
        // One field, then something else.
        assert_eq!(
            run_in(quote! { R -> () = F "\t" "x" F "\t" -> { } #rules }),
            None
        );
        // Two, then one that differs: the run is the two.
        assert_eq!(
            run_in(quote! { R -> () = F "\t" F "\t" S ";" -> { } #rules }),
            Some(2)
        );
    }

    /// Only a field whose value nobody reads and whose rule is no more than
    /// the `until` is scanned past.
    #[test]
    fn a_field_that_is_more_than_its_until_is_not_fused() {
        for rules in [
            // Bound.
            quote! { R -> () = a:until("\t" | "\n") "\t" until("\t" | "\n") "\t" -> { } },
            // An action.
            quote! {
                R -> () = F "\t" F "\t" -> { }
                rule F -> usize = s:until("\t" | "\n") -> { s.len() }
            },
            // A label.
            quote! {
                R -> () = F "\t" F "\t" -> { }
                F -> () # "field" = until("\t" | "\n") -> { }
            },
            // Four stops, or a multi-byte one.
            quote! { R -> () = F "\t" F "\t" -> { } rule F = until("\t" | "\n" | ";" | ",") -> { } },
            quote! { R -> () = F "\t" F "\t" -> { } rule F = until("\t" | "ab") -> { } },
        ] {
            assert_eq!(run_in(rules.clone()), None, "{rules}");
        }
        // A syntactic rule skips trivia between the elements.
        let syntactic = quote! {
            r -> () = F "\t" F "\t" -> { }
            rule F = until("\t" | "\n") -> { }
        };
        assert_eq!(run_of("r", syntactic), None);
    }
}
