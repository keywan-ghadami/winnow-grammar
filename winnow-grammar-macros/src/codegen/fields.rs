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
use super::expr::ScanSet;
use proc_macro2::{Span, TokenStream};
use quote::quote_spanned;
use winnow_grammar_model::model::ModelPattern;

impl Codegen<'_> {
    /// The scan set of a field: `until(S)` with nothing bound, or a call of
    /// a rule of the grammar whose one alternative is that and whose action
    /// is empty, when every needle of `S` is one byte and there are two or
    /// three of them - what `rt::FindBytes2` / `rt::FindBytes3` search.
    fn field_set(&self, p: &ModelPattern) -> Option<ScanSet> {
        let terminator = match p {
            ModelPattern::Until {
                binding: None,
                pattern,
                ..
            } => pattern,
            ModelPattern::RuleCall {
                binding: None,
                rule_path,
                generics,
                args,
                ..
            } if generics.is_empty() && args.is_empty() => {
                let name = rule_path.get_ident()?.to_string();
                let rule = self.grammar.rules.iter().find(|r| r.name == name)?;
                let [variant] = rule.variants.as_slice() else {
                    return None;
                };
                let empty_action = match syn::parse2::<syn::Block>(variant.action.clone()) {
                    Ok(block) => block.stmts.is_empty(),
                    Err(_) => variant.action.is_empty(),
                };
                if !rule.params.is_empty()
                    || !rule.generics.params.is_empty()
                    || rule.label.is_some()
                    || variant.label.is_some()
                    || variant.with_span
                    || !empty_action
                {
                    return None;
                }
                match variant.pattern.as_slice() {
                    [
                        ModelPattern::Until {
                            binding: None,
                            pattern,
                            ..
                        },
                    ] => pattern,
                    _ => return None,
                }
            }
            _ => return None,
        };
        let set = self.scan_terminator(terminator)?;
        let single = set.class.is_none()
            && (2..=3).contains(&set.needles())
            && set.lits.iter().all(|l| l.len() == 1);
        single.then_some(set)
    }

    /// The separator byte after a field of `set`: an unbound literal of one
    /// byte that is one of the set's literals.
    fn field_sep(set: &ScanSet, p: &ModelPattern) -> Option<u8> {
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
        (text.len() == 1 && set.lits.contains(&text)).then(|| text.as_bytes()[0])
    }

    /// How many fields a run fused at `patterns[at..]` holds: at least two
    /// pairs of a field and its separator, each generated as the same code
    /// as the first. `None` where there is no such run, and in a syntactic
    /// sequence, whose whitespace skips between the elements the scan would
    /// pass over.
    pub(super) fn field_run(
        &self,
        patterns: &[ModelPattern],
        at: usize,
        in_cut: bool,
        is_lexical: bool,
    ) -> Option<usize> {
        if !is_lexical {
            return None;
        }
        let unit = |i: usize| -> Option<String> {
            let field = patterns.get(i)?;
            let sep = patterns.get(i + 1)?;
            let set = self.field_set(field)?;
            Self::field_sep(&set, sep)?;
            let field = self.generate_step(field, in_cut, true);
            let sep = self.generate_step(sep, in_cut, true);
            Some(format!("{field} {sep}"))
        };
        let first = unit(at)?;
        let mut n = 1;
        while unit(at + 2 * n).is_some_and(|u| u == first) {
            n += 1;
        }
        (n >= 2).then_some(n)
    }

    /// The statements of a run of `n` fields at `patterns[at..]`, as
    /// [`field_run`](Self::field_run) found it: the fused scan, then the
    /// unfused pairs for the fields it did not find.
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
        let field = &patterns[at];
        let sep_pattern = &patterns[at + 1];
        let set = self.field_set(field).expect("a field run's field");
        let sep = Self::field_sep(&set, sep_pattern).expect("a field run's separator");
        let mut bytes: Vec<u8> = set.lits.iter().map(|l| l.as_bytes()[0]).collect();
        if set.line_ending {
            bytes.push(b'\n');
        }
        let find = if bytes.len() == 2 {
            quote_spanned! {span=> ::winnow_grammar::rt::FindBytes2 }
        } else {
            quote_spanned! {span=> ::winnow_grammar::rt::FindBytes3 }
        };
        let scan = quote_spanned! {span=>
            {
                static FIND: #find = #find::new(#(#bytes),*);
                #rts::fields(&FIND, #sep, #n)
            }
        };
        let scan = self.edge(scan, None);
        let found = quote::format_ident!("__wg_fields", span = span);
        let field_step = self.generate_step(field, in_cut, true);
        let sep_step = self.generate_step(sep_pattern, in_cut, true);
        quote_spanned! {span=>
            let #found: usize = #scan.parse_next(#input)?;
            for _ in #found..#n {
                #field_step
                #sep_step
            }
        }
    }
}
