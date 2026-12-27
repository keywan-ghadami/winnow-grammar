use super::Codegen;
use proc_macro2::{Span, TokenStream};
use quote::{quote, quote_spanned};
use std::collections::HashMap;
use winnow_grammar_model::model::{Argument, ModelPattern, Rule};
use winnow_grammar_model::parser::{DynBounds, DynMax};

/// The widest tuple winnow implements `Alt` for.
const ALT_MAX: usize = 9;
/// The widest tuple winnow implements `Parser` for.
const SEQ_MAX: usize = 11;

/// `alt((…))` over any number of alternatives. winnow 1.0 implements `Alt` for
/// at most nine, so a wider choice is nested, nine at a time, in order: the
/// first that succeeds is still the first written.
pub(crate) fn alt_of(alts: Vec<TokenStream>) -> TokenStream {
    let span = Span::mixed_site();
    if alts.len() <= ALT_MAX {
        return quote_spanned! {span=> ::winnow::combinator::alt(( #(#alts),* )) };
    }
    let groups = alts
        .chunks(ALT_MAX)
        .map(|c| match c {
            [one] => one.clone(),
            _ => quote_spanned! {span=> ::winnow::combinator::alt(( #(#c),* )) },
        })
        .collect();
    alt_of(groups)
}

/// The tuple of a sequence, `(p0, p1, …)`. winnow 1.0 implements `Parser` for
/// tuples of at most eleven; a longer sequence is a closure that runs the
/// parsers in turn and yields the same flat tuple.
fn seq_of(parsers: Vec<TokenStream>, input_ty: &TokenStream) -> TokenStream {
    let span = Span::mixed_site();
    if parsers.len() <= SEQ_MAX {
        return quote_spanned! {span=> ( #(#parsers),* ) };
    }
    let ps: Vec<syn::Ident> = (0..parsers.len())
        .map(|n| syn::Ident::new(&format!("__p{n}"), span))
        .collect();
    let os: Vec<syn::Ident> = (0..parsers.len())
        .map(|n| syn::Ident::new(&format!("__o{n}"), span))
        .collect();
    quote_spanned! {span=>
        {
            #( let mut #ps = #parsers; )*
            move |i: &mut #input_ty| {
                #(
                    let #os = match ::winnow::Parser::parse_next(&mut #ps, i) {
                        ::core::result::Result::Ok(o) => o,
                        ::core::result::Result::Err(e) => return ::core::result::Result::Err(e),
                    };
                )*
                ::core::result::Result::Ok(( #(#os),* ))
            }
        }
    }
}

/// Whether a guard in a sequence reads a label bound before it in the same
/// sequence (ADR 26 D4): any guard after an element with a label.
fn guard_reads_a_label(seq: &[ModelPattern]) -> bool {
    let mut labelled = false;
    for p in seq {
        if labelled && matches!(p, ModelPattern::Guard { .. }) {
            return true;
        }
        labelled |= get_inner_binding(p).is_some();
    }
    false
}

/// A sequence whose guard reads a label bound before it in the sequence, as
/// a closure of statements: each parser runs where the one before it ended,
/// a labelled value is bound to its label, so a guard built after it sees
/// it, and the closure yields the same flat tuple as [`seq_of`]. The
/// parsers are built inside the closure, so it borrows what they read (a
/// rule's arguments) instead of moving it.
fn seq_bound(
    parsers: Vec<TokenStream>,
    names: Vec<Option<syn::Ident>>,
    input_ty: &TokenStream,
) -> TokenStream {
    let span = Span::mixed_site();
    let os: Vec<TokenStream> = names
        .iter()
        .enumerate()
        .map(|(n, name)| match name {
            Some(name) => quote! { #name },
            None => {
                let o = syn::Ident::new(&format!("__o{n}"), span);
                quote! { #o }
            }
        })
        .collect();
    quote_spanned! {span=>
        (|i: &mut #input_ty| {
            #(
                let #os = match ::winnow::Parser::parse_next(&mut #parsers, i) {
                    ::core::result::Result::Ok(o) => o,
                    ::core::result::Result::Err(e) => return ::core::result::Result::Err(e),
                };
            )*
            ::core::result::Result::Ok(( #(#os),* ))
        })
    }
}

/// The arguments of a built-in that wraps patterns (`text(p)`, `dec(p)`), or
/// the error for one that is a value: those take a pattern, not a value.
fn pattern_args(args: &[Argument]) -> Result<Vec<ModelPattern>, TokenStream> {
    args.iter()
        .map(|a| match a {
            Argument::Positional(p) | Argument::Named(_, p) => Ok(p.clone()),
            Argument::Value(_, e) => Err(syn::Error::new_spanned(
                e,
                "this built-in takes a pattern, not a value",
            )
            .to_compile_error()),
        })
        .collect()
}

pub(crate) fn set_binding(pattern: &mut ModelPattern, new_binding: Option<syn::Ident>) {
    match pattern {
        ModelPattern::RuleCall { binding, .. } => *binding = new_binding,
        ModelPattern::Group { binding, .. } => *binding = new_binding,
        ModelPattern::Lit { binding, .. } => *binding = new_binding,
        ModelPattern::Recover { binding, .. } => *binding = new_binding,
        ModelPattern::Until { binding, .. } => *binding = new_binding,
        ModelPattern::Peek(_, binding, _) => *binding = new_binding,
        ModelPattern::Count { binding, .. } | ModelPattern::Fold { binding, .. } => {
            *binding = new_binding
        }
        ModelPattern::Optional(inner, _)
        | ModelPattern::Repeat(inner, _)
        | ModelPattern::Plus(inner, _)
        | ModelPattern::Bounded { pattern: inner, .. }
        | ModelPattern::SpanBinding(inner, _, _)
        | ModelPattern::LexicalScope(inner, _)
        | ModelPattern::SpacedScope(inner, _)
        | ModelPattern::Not(inner, _) => set_binding(inner, new_binding),
        ModelPattern::Parenthesized(inner, _)
        | ModelPattern::Bracketed(inner, _)
        | ModelPattern::Braced(inner, _) => {
            // Only with exactly one element is it unambiguous what the
            // binding refers to.
            if let [single] = inner.as_mut_slice() {
                set_binding(single, new_binding);
            }
        }
        _ => {}
    }
}

/// Substitutes type parameters in an action block (`Vec::<T>::new()`).
struct TypeSubst<'a>(&'a HashMap<String, syn::Type>);

impl syn::visit_mut::VisitMut for TypeSubst<'_> {
    fn visit_type_mut(&mut self, ty: &mut syn::Type) {
        replace_type(ty, self.0);
        syn::visit_mut::visit_type_mut(self, ty);
    }
}

pub(crate) fn replace_type(ty: &mut syn::Type, subst: &HashMap<String, syn::Type>) {
    match ty {
        syn::Type::Path(type_path) => {
            if type_path.qself.is_none() && type_path.path.segments.len() == 1 {
                let ident = type_path.path.segments[0].ident.to_string();
                if let Some(new_ty) = subst.get(&ident) {
                    *ty = new_ty.clone();
                    return;
                }
            }
            for seg in &mut type_path.path.segments {
                if let syn::PathArguments::AngleBracketed(args) = &mut seg.arguments {
                    for arg in &mut args.args {
                        if let syn::GenericArgument::Type(inner_ty) = arg {
                            replace_type(inner_ty, subst);
                        }
                    }
                }
            }
        }
        syn::Type::Reference(type_ref) => replace_type(&mut type_ref.elem, subst),
        syn::Type::Tuple(type_tuple) => {
            for elem in &mut type_tuple.elems {
                replace_type(elem, subst);
            }
        }
        syn::Type::Array(type_arr) => replace_type(&mut type_arr.elem, subst),
        syn::Type::Slice(type_slice) => replace_type(&mut type_slice.elem, subst),
        syn::Type::Paren(type_paren) => replace_type(&mut type_paren.elem, subst),
        _ => {}
    }
}

/// A terminator whose match is a fixed string, or a few of them - what a
/// scan can *find* rather than *try* at every position. See
/// [`Codegen::scan_terminator`] for what qualifies and
/// [`Codegen::generate_skip_to`] for the parser it becomes.
pub(super) struct ScanSet {
    /// String and char literals, deduplicated. `"\n"` is folded into
    /// `line_ending` when both are present.
    pub(super) lits: Vec<String>,
    /// The built-in `line_ending`: `\n`, with one look back for `\r`.
    pub(super) line_ending: bool,
    /// An ASCII class built-in (`digit`, `hex_digit`, `alpha1`, ...), as the
    /// constant of `ascii::AsciiClass`: the scan stops at its first byte.
    /// Only alone - a class with a literal beside it is no scan set.
    pub(super) class: Option<&'static str>,
}

impl ScanSet {
    /// How many distinct byte strings the scan has to look for. The one-pass
    /// scan handles up to three (`memchr3` over the first bytes, then a
    /// check); more than that takes the position-by-position path.
    pub(super) fn needles(&self) -> usize {
        self.lits.len() + usize::from(self.line_ending) + usize::from(self.class.is_some())
    }
}

/// What a builtin expects - the text after `expected …`.
fn builtin_expectation(name: &str) -> Option<&'static str> {
    Some(match name {
        "ident" | "raw_ident" => "identifier",
        "string" => "string literal",
        "char" => "character literal",
        "any" => "any character",
        "byte" => "a byte",
        "alpha1" => "letters",
        "digit" => "a digit",
        "digit1" => "digits",
        "hex_digit" => "a hex digit",
        "hex_digit0" | "hex_digit1" => "hex digits",
        "oct_digit0" | "oct_digit1" => "octal digits",
        "binary_digit0" | "binary_digit1" => "binary digits",
        "space0" | "space1" | "multispace0" | "multispace1" => "whitespace",
        "line_ending" => "line ending",
        "eof" => "end of input",
        "frame_end" => "the frame boundary",
        "u8" | "u16" | "u32" | "u64" | "u128" | "usize" | "i8" | "i16" | "i32" | "i64" | "i128"
        | "isize" => "integer literal",
        "f32" | "f64" => "float literal",
        "bool" => "`true` or `false`",
        _ => return None,
    })
}

/// The built-ins a terminator can stop at as one ASCII class: the single
/// characters `digit` and `hex_digit`, and the runs of at least one, which
/// begin where their class does. A run of at least zero matches everywhere
/// and is no terminator.
fn terminator_class(name: &str) -> Option<&'static str> {
    match name {
        "digit" => Some("DIGIT"),
        "hex_digit" => Some("HEX_DIGIT"),
        _ => ascii_class(name)
            .filter(|&(_, min)| min == 1)
            .map(|(class, _)| class),
    }
}

/// The built-ins of one character that a run of is a run of one ASCII class:
/// `digit+` is `digit1`.
fn char_run_class(name: &str) -> Option<&'static str> {
    match name {
        "digit" => Some("DIGIT"),
        "hex_digit" => Some("HEX_DIGIT"),
        _ => None,
    }
}

/// The built-ins that are a run of one ASCII class: the class, an associated
/// constant of `ascii::AsciiClass`, and the least length of the run.
fn ascii_class(name: &str) -> Option<(&'static str, usize)> {
    Some(match name {
        "alpha1" => ("ALPHA", 1),
        "digit1" => ("DIGIT", 1),
        "hex_digit0" => ("HEX_DIGIT", 0),
        "hex_digit1" => ("HEX_DIGIT", 1),
        "oct_digit0" => ("OCT_DIGIT", 0),
        "oct_digit1" => ("OCT_DIGIT", 1),
        "binary_digit0" => ("BINARY_DIGIT", 0),
        "binary_digit1" => ("BINARY_DIGIT", 1),
        "space0" => ("SPACE", 0),
        "space1" => ("SPACE", 1),
        "multispace0" => ("MULTISPACE", 0),
        "multispace1" => ("MULTISPACE", 1),
        _ => return None,
    })
}

/// Substitutes the parser parameters (`subst`) and the type parameters
/// (`type_subst`) in a template. One traversal for both.
pub(crate) fn substitute_pattern(
    pattern: &mut ModelPattern,
    subst: &HashMap<String, ModelPattern>,
    type_subst: &HashMap<String, syn::Type>,
) {
    match pattern {
        ModelPattern::RuleCall {
            rule_path,
            binding,
            generics,
            args,
        } => {
            if let Some(ident) = rule_path.segments.last().map(|s| s.ident.to_string())
                && let Some(new_pat) = subst.get(&ident)
            {
                let mut cloned = new_pat.clone();
                // Carry the binding ("elements:") over to the argument when substituting.
                if binding.is_some() {
                    set_binding(&mut cloned, binding.clone());
                }
                *pattern = cloned;
                return;
            }
            // Not a parameter: then an ordinary call whose own generics and
            // arguments may contain the template parameters
            // (`inner<T>(x=item)`).
            for ty in generics.iter_mut() {
                replace_type(ty, type_subst);
            }
            for arg in args.iter_mut() {
                match arg {
                    Argument::Positional(p) | Argument::Named(_, p) => {
                        substitute_pattern(p, subst, type_subst);
                    }
                    Argument::Value(..) => {}
                }
            }
        }
        ModelPattern::Group { alts, .. } => {
            for (seq, _, _) in alts {
                for p in seq {
                    substitute_pattern(p, subst, type_subst);
                }
            }
        }
        ModelPattern::Optional(inner, _)
        | ModelPattern::Repeat(inner, _)
        | ModelPattern::Plus(inner, _)
        | ModelPattern::Bounded { pattern: inner, .. }
        | ModelPattern::SpanBinding(inner, _, _)
        | ModelPattern::Peek(inner, _, _)
        | ModelPattern::Not(inner, _)
        | ModelPattern::Count { pattern: inner, .. }
        | ModelPattern::LexicalScope(inner, _)
        | ModelPattern::SpacedScope(inner, _) => {
            substitute_pattern(inner, subst, type_subst);
        }
        ModelPattern::Fold { pattern, sep, .. } => {
            substitute_pattern(pattern, subst, type_subst);
            if let Some(sep) = sep {
                substitute_pattern(sep, subst, type_subst);
            }
        }
        ModelPattern::Parenthesized(inner, _)
        | ModelPattern::Bracketed(inner, _)
        | ModelPattern::Braced(inner, _) => {
            for p in inner {
                substitute_pattern(p, subst, type_subst);
            }
        }
        ModelPattern::Recover { body, sync, .. } => {
            substitute_pattern(body, subst, type_subst);
            substitute_pattern(sync, subst, type_subst);
        }
        ModelPattern::Until { pattern: inner, .. } => {
            substitute_pattern(inner, subst, type_subst);
        }
        ModelPattern::Lit { .. }
        | ModelPattern::Fail { .. }
        | ModelPattern::Guard { .. }
        | ModelPattern::Cut(_) => {}
    }
}

pub(crate) fn get_inner_binding(pattern: &ModelPattern) -> Option<&syn::Ident> {
    match pattern {
        ModelPattern::RuleCall { binding, .. } => binding.as_ref(),
        ModelPattern::Group { alts, binding, .. } => {
            if let Some(b) = binding {
                return Some(b);
            }
            if alts.len() == 1 && alts[0].0.len() == 1 {
                get_inner_binding(&alts[0].0[0])
            } else {
                None
            }
        }
        ModelPattern::Lit { binding, .. } => binding.as_ref(),
        ModelPattern::Optional(inner, _) => get_inner_binding(inner),
        ModelPattern::Repeat(inner, _) => get_inner_binding(inner),
        ModelPattern::Plus(inner, _) => get_inner_binding(inner),
        ModelPattern::Bounded { pattern, .. } => get_inner_binding(pattern),
        ModelPattern::SpanBinding(inner, _, _) => get_inner_binding(inner),
        ModelPattern::Recover { binding, .. } => binding.as_ref(),
        ModelPattern::Until { binding, .. } => binding.as_ref(),
        ModelPattern::Peek(_, binding, _) => binding.as_ref(),
        ModelPattern::Count { binding, .. } | ModelPattern::Fold { binding, .. } => {
            binding.as_ref()
        }
        ModelPattern::Parenthesized(inner, _)
        | ModelPattern::Bracketed(inner, _)
        | ModelPattern::Braced(inner, _) => {
            if inner.len() == 1 {
                get_inner_binding(&inner[0])
            } else {
                None
            }
        }
        ModelPattern::LexicalScope(inner, _) | ModelPattern::SpacedScope(inner, _) => {
            get_inner_binding(inner)
        }
        _ => None,
    }
}

/// Whether a sequence holds a cut `=>` of its own (not one nested deeper).
fn has_cut(patterns: &[ModelPattern]) -> bool {
    patterns.iter().any(|p| matches!(p, ModelPattern::Cut(_)))
}

impl<'a> Codegen<'a> {
    /// The steps of a sequence. One holding a cut `=>` is a cut scope: what
    /// was recorded before the cut does not compete with an error after it,
    /// and competes again once the sequence matched (the cut is then over).
    pub fn generate_sequence_steps(
        &self,
        patterns: &[ModelPattern],
        in_cut: bool,
        is_lexical: bool,
    ) -> TokenStream {
        let steps = self.generate_sequence_steps_unscoped(patterns, in_cut, is_lexical);
        if !has_cut(patterns) {
            return steps;
        }
        let (begin, end) = self.cut_scope_stmts();
        quote! { #begin #steps #end }
    }

    /// The statements that open and close a cut scope, around steps that
    /// leave their bindings in scope.
    pub fn cut_scope_stmts(&self) -> (TokenStream, TokenStream) {
        let span = Span::mixed_site();
        let input = &self.input_ident;
        let n = self.cut_counter.get();
        self.cut_counter.set(n + 1);
        let depth = quote::format_ident!("__wg_cut_{}", n, span = span);
        (
            if self.generic_ctx {
                quote_spanned! {span=> let #depth = ::winnow_grammar::rt::cut_begin(#input); }
            } else {
                quote_spanned! {span=> let #depth = ::winnow_grammar::rt::recorded_cut_begin::<_, _, __WgEr>(#input); }
            },
            if self.generic_ctx {
                quote_spanned! {span=> ::winnow_grammar::rt::cut_end(#input, #depth); }
            } else {
                quote_spanned! {span=> ::winnow_grammar::rt::recorded_cut_end::<_, _, __WgEr>(#input, #depth); }
            },
        )
    }

    /// [`generate_sequence_steps`](Self::generate_sequence_steps) without
    /// the cut scope: for a caller that closes the scope itself, or whose
    /// steps are split where the scope cannot be closed.
    pub fn generate_sequence_steps_unscoped(
        &self,
        patterns: &[ModelPattern],
        mut in_cut: bool,
        is_lexical: bool,
    ) -> TokenStream {
        // A lexical sequence skips nothing between its elements, so a run of
        // fixed-shape ones can be matched by index (ADR 24 §8).
        // Not where edges are tracked: a run reads by index, past every
        // parser that would note the end (ADR 27 §3).
        if is_lexical
            && !self.streaming.get()
            && let Some(steps) = self.fixed_sequence_steps(patterns, in_cut)
        {
            return steps;
        }
        let mut steps = Vec::new();
        let input = &self.input_ident;

        let mut i = 0;
        while i < patterns.len() {
            // A run of fields is one scan (Nikaia #4532); only in a lexical
            // sequence, so there is no skip inside it.
            if let Some(n) = self.field_run(patterns, i, is_lexical) {
                steps.push(self.field_run_steps(patterns, i, n, in_cut));
                i += 2 * n;
                continue;
            }
            let p = &patterns[i];
            // The skip in front of `=>` comes before the commitment; every
            // skip after it is under the cut (`rt::skip_trivia_cut`).
            let skip_in_cut = in_cut;
            if let ModelPattern::Cut(_) = p {
                in_cut = true;
            }

            if i > 0 && !is_lexical {
                steps.push(self.skip_stmt(input, skip_in_cut));
            }

            steps.push(self.generate_step(p, in_cut, is_lexical));
            i += 1;
        }
        quote! { #(#steps)* }
    }

    /// The trivia skip between two elements, as a statement: under a cut a
    /// failing skip is a cut failure.
    pub fn skip_stmt(&self, input: &syn::Ident, in_cut: bool) -> TokenStream {
        let ws = self.ws();
        if self.ws_empty {
            quote! {}
        } else if in_cut {
            quote! { ::winnow_grammar::rt::skip_trivia_cut(#ws, #input)?; }
        } else {
            quote! { ::winnow_grammar::rt::skip_trivia(#ws, #input)?; }
        }
    }

    pub fn generate_step(
        &self,
        pattern: &ModelPattern,
        in_cut: bool,
        is_lexical: bool,
    ) -> TokenStream {
        let span = Span::mixed_site();
        let input = &self.input_ident;

        if let ModelPattern::Group { alts, .. } = pattern
            && alts.len() == 1
        {
            return self.generate_sequence_steps(&alts[0].0, in_cut, is_lexical);
        }

        match pattern {
            ModelPattern::Parenthesized(inner, _) => {
                return self.generate_delimited_step(inner, "(", ")", in_cut, is_lexical);
            }
            ModelPattern::Bracketed(inner, _) => {
                return self.generate_delimited_step(inner, "[", "]", in_cut, is_lexical);
            }
            ModelPattern::Braced(inner, _) => {
                return self.generate_delimited_step(inner, "{", "}", in_cut, is_lexical);
            }
            _ => {}
        }

        let binding = get_inner_binding(pattern);
        let is_discarded = binding.is_none();

        let parser_expr = self.generate_parser_expr(pattern, is_lexical, is_discarded);
        let parser_expr = if in_cut {
            let cut = self.cut(span);
            quote_spanned! {span=> #cut(#parser_expr) }
        } else {
            parser_expr
        };

        match binding {
            Some(name) => match pattern {
                ModelPattern::SpanBinding(_, span_var, _) => {
                    let moved = self.span_moved(span_var);
                    quote_spanned! {span=>
                        let (#name, #span_var) = #parser_expr.with_span().parse_next(#input)?;
                        #moved
                    }
                }
                // A repetition collects, so the annotation helps inference -
                // unless it is a run of characters, which is text.
                ModelPattern::Repeat(inner, _)
                | ModelPattern::Plus(inner, _)
                | ModelPattern::Bounded { pattern: inner, .. }
                    if !self.is_char_class(inner) =>
                {
                    let list = self.collection();
                    quote_spanned! {span=>
                        let #name: #list<_> = #parser_expr.parse_next(#input)?;
                    }
                }
                // A fold's value is the accumulator, whose type comes from
                // `init`, and a count's is the `usize` it mapped to - neither
                // is a collection, so neither must be annotated as one.
                ModelPattern::Fold { .. } | ModelPattern::Count { .. } => quote_spanned! {span=>
                    let #name = #parser_expr.parse_next(#input)?;
                },
                _ => quote_spanned! {span=>
                    let #name = #parser_expr.parse_next(#input)?;
                },
            },
            None => match pattern {
                ModelPattern::SpanBinding(_, span_var, _) => {
                    let moved = self.span_moved(span_var);
                    quote_spanned! {span=>
                        let (_, #span_var) = #parser_expr.with_span().parse_next(#input)?;
                        #moved
                    }
                }
                // Explicitly discard result for unbinded repetitions to help type inference (e.g. Accumulate<()>)
                ModelPattern::Repeat(_, _)
                | ModelPattern::Plus(_, _)
                | ModelPattern::Bounded { .. } => quote_spanned! {span=>
                    let _: () = #parser_expr.parse_next(#input)?;
                },
                _ => quote_spanned! {span=>
                    let _ = #parser_expr.parse_next(#input)?;
                },
            },
        }
    }

    /// In a stream's steps, a span bound with `@` is moved to the whole
    /// input's positions.
    fn span_moved(&self, span_var: &syn::Ident) -> TokenStream {
        if !self.moves_spans() {
            return TokenStream::new();
        }
        let input = &self.input_ident;
        let at = if self.streams.drops {
            quote! { span_past }
        } else {
            quote! { span_at }
        };
        quote_spanned! {Span::mixed_site()=>
            let #span_var = ::winnow_grammar::rt::#at(#input, #span_var);
        }
    }

    /// One delimiter of `paren(…)`, `[…]` or `brace(…)`: a one-byte literal
    /// like any other, so a missing `(` is an expectation in the message - a
    /// bare `literal` only reports the position.
    fn delimiter(&self, d: &str) -> TokenStream {
        let rts = self.rts();
        let byte = d.as_bytes()[0];
        quote! { #rts::lit_byte(#byte, #d, ::core::option::Option::None) }
    }

    /// What wraps an element behind a cut `=>`: winnow's `cut_err`, and where
    /// a `recover(…)` has to tell such a cut from an action's own, the same
    /// with a note that it is a `=>`'s (`rt::cut`;
    /// `winnow_grammar_model::recover`). The note is made on the failing path
    /// alone and still slowed the matching one.
    fn cut(&self, span: proc_macro2::Span) -> TokenStream {
        if self.noted_rules.contains(&*self.current_rule.borrow()) {
            quote_spanned! {span=> ::winnow_grammar::rt::cut }
        } else {
            quote_spanned! {span=> ::winnow::combinator::cut_err }
        }
    }

    pub fn generate_delimited_step(
        &self,
        inner: &[ModelPattern],
        open: &str,
        close: &str,
        in_cut: bool,
        is_lexical: bool,
    ) -> TokenStream {
        let span = Span::mixed_site();
        let input = &self.input_ident;

        // Sequence: Open, (ws), Inner, (ws), Close

        let open_parser = self.edge(self.delimiter(open), None);
        let open_stmt = if in_cut {
            let cut = self.cut(span);
            quote_spanned! {span=> let _ = #cut(#open_parser).parse_next(#input)?; }
        } else {
            quote_spanned! {span=> let _ = #open_parser.parse_next(#input)?; }
        };

        // Infix WS between Open and Inner
        let ws_before_inner = if !is_lexical {
            self.skip_stmt(input, in_cut)
        } else {
            quote! {}
        };

        let inner_steps = self.generate_sequence_steps_unscoped(inner, in_cut, is_lexical);

        let inner_triggers_cut = has_cut(inner);
        let final_cut = in_cut || inner_triggers_cut;
        // A cut inside holds up to the closing delimiter.
        let (scope_begin, scope_end) = if inner_triggers_cut {
            self.cut_scope_stmts()
        } else {
            (TokenStream::new(), TokenStream::new())
        };

        // Infix WS between Inner and Close
        let ws_before_close = if !is_lexical {
            self.skip_stmt(input, final_cut)
        } else {
            quote! {}
        };

        let close_parser = self.edge(self.delimiter(close), None);
        let close_stmt = if final_cut {
            let cut = self.cut(span);
            quote_spanned! {span=> let _ = #cut(#close_parser).parse_next(#input)?; }
        } else {
            quote_spanned! {span=> let _ = #close_parser.parse_next(#input)?; }
        };

        quote_spanned! {span=>
            #open_stmt
            #scope_begin
            #ws_before_inner
            #inner_steps
            #ws_before_close
            #close_stmt
            #scope_end
        }
    }

    pub fn generate_argument_expr(&self, arg: &Argument, is_lexical: bool) -> TokenStream {
        let span = Span::mixed_site();
        let pattern = match arg {
            Argument::Positional(p) => p,
            Argument::Named(_, p) => p,
            // Passed as it is: the parameter's type decides (ADR 26 D2). As
            // a clone, because the call may sit in a closure that runs again
            // - an element of `*` - and a value that is not `Copy` cannot be
            // moved out of it; for a number the clone is the copy.
            Argument::Value(_, e) => {
                return quote_spanned! {span=> ::core::clone::Clone::clone(&(#e)) };
            }
        };

        match pattern {
            ModelPattern::Lit { lit, .. } => match lit {
                syn::Lit::Int(_) | syn::Lit::Bool(_) => quote_spanned! {span=> #lit },
                _ => self.generate_parser_expr(pattern, is_lexical, false),
            },
            _ => self.generate_parser_expr(pattern, is_lexical, false),
        }
    }

    /// The result type of an argument pattern - for inferring missing type
    /// parameters of a template.
    ///
    /// A literal yields `()`, a user rule its declared return type, a builtin
    /// the type from its declaration. Everything else (groups, repetitions)
    /// remains open - then the caller has to spell out the generics.
    fn infer_type(&self, pattern: &ModelPattern) -> Option<syn::Type> {
        use winnow_grammar_model::Backend;
        match pattern {
            ModelPattern::Lit { .. } => Some(syn::parse_quote!(())),
            ModelPattern::RuleCall { rule_path, .. } => {
                let name = rule_path.segments.last()?.ident.to_string();
                if let Some(rule) = self.grammar.rules.iter().find(|r| r.name == name) {
                    return Some(rule.return_type.clone());
                }
                // What differs in a byte grammar: what a literal-like
                // built-in matched is bytes (ADR 25). `any` is a checked
                // `char` there too, and `byte` the raw `u8`.
                if self.is_bytes() {
                    match name.as_str() {
                        "line_ending" | "frame_end" => return Some(syn::parse_quote!(&'a [u8])),
                        _ => {}
                    }
                }
                crate::WinnowBackend::get_builtins()
                    .iter()
                    .find(|b| b.name == name)
                    .and_then(|b| syn::parse_str::<syn::Type>(b.return_type).ok())
            }
            _ => None,
        }
    }

    /// Can this terminator be *scanned* for rather than *tried* at every
    /// position? Only one whose alternatives are all fixed strings can: a
    /// literal, the built-in `line_ending` (two shapes, settled by one look
    /// back), the built-in `eof` (nothing to look for: the scan runs to the
    /// end), or a group of such alternatives - `until(";" | "\n")`. A rule of
    /// the grammar's own under one of those names is that rule, not the
    /// built-in - the same precedence `generate_rule_call_parser` gives it -
    /// and takes the slow path.
    pub(super) fn scan_terminator(&self, pattern: &ModelPattern) -> Option<ScanSet> {
        self.scan_set_of(std::slice::from_ref(pattern))
    }

    /// [`scan_terminator`](Self::scan_terminator) for a terminator given as
    /// several alternatives: `not("\"") not("\\") any` stops at either.
    fn scan_set_of(&self, alternatives: &[ModelPattern]) -> Option<ScanSet> {
        let mut set = ScanSet {
            lits: Vec::new(),
            line_ending: false,
            class: None,
        };
        for pattern in alternatives {
            if !self.collect_scan_set(pattern, &mut set) {
                return None;
            }
        }
        if set.line_ending {
            set.lits.retain(|l| l != "\n");
        }
        if set.class.is_some() && (set.line_ending || !set.lits.is_empty()) {
            return None;
        }
        Some(set)
    }

    fn collect_scan_set(&self, pattern: &ModelPattern, set: &mut ScanSet) -> bool {
        match pattern {
            ModelPattern::Lit { lit, .. } => {
                let text = match lit {
                    syn::Lit::Str(s) => s.value(),
                    syn::Lit::Char(c) => c.value().to_string(),
                    _ => return false,
                };
                if !set.lits.contains(&text) {
                    set.lits.push(text);
                }
                true
            }
            ModelPattern::RuleCall {
                rule_path,
                generics,
                args,
                ..
            } if generics.is_empty() && args.is_empty() => {
                let Some(name) = rule_path.segments.last().map(|s| s.ident.to_string()) else {
                    return false;
                };
                if self.user_rules.contains(&name) {
                    // A rule that matches nothing but literals is scanned for
                    // as those literals. Only a lexical one qualifies - a
                    // syntactic rule begins with whitespace, so it does not
                    // start where its literal does. See
                    // `analysis::literal_rules`.
                    let Some(lits) = self.literal_rules.get(&name) else {
                        return false;
                    };
                    for l in lits {
                        if !set.lits.contains(l) {
                            set.lits.push(l.clone());
                        }
                    }
                    return true;
                }
                match name.as_str() {
                    "line_ending" => {
                        set.line_ending = true;
                        true
                    }
                    "eof" => true,
                    // An ASCII class: found a word at a time. Two different
                    // classes are no one scan.
                    name if terminator_class(name).is_some() => {
                        let class = terminator_class(name);
                        if set.class.is_some() && set.class != class {
                            return false;
                        }
                        set.class = class;
                        true
                    }
                    winnow_grammar_model::frame::FRAME_END => {
                        // Resolved for this rule by the frame check.
                        let Some(b) = self.current_boundary.borrow().clone() else {
                            return false;
                        };
                        if !set.lits.contains(&b) {
                            set.lits.push(b);
                        }
                        true
                    }
                    _ => false,
                }
            }
            ModelPattern::Group { alts, .. } => {
                alts.iter().all(|(seq, _, _)| match seq.as_slice() {
                    [single] => self.collect_scan_set(single, set),
                    _ => false,
                })
            }
            _ => false,
        }
    }

    /// The parser that consumes everything before `terminator` and yields it
    /// as `&'a str`, without consuming the terminator. Never fails: with no
    /// terminator ahead it consumes to the end of the input.
    ///
    /// This is the skip in `until(…)` and in `recover(…)`, so both get the same
    /// value and the same fast path. A terminator the scan can find is found
    /// in one pass with `memchr`; anything else has to be tried at every
    /// position, a parser call per character. What a terminator means does
    /// not depend on where the rule is used: a `#[frame]` elsewhere in the
    /// grammar changes nothing here (see `winnow_grammar_model::frame`).
    fn generate_skip_to(&self, terminator: &ModelPattern, is_lexical: bool) -> TokenStream {
        let span = Span::mixed_site();
        let set = self
            .scan_terminator(terminator)
            .filter(|s| s.needles() <= 3);
        match set {
            Some(set) => self.generate_scan(&set),
            None => {
                // The terminator is only looked for, never read.
                let p = self.with_covering(false, || {
                    self.generate_parser_expr(terminator, is_lexical, true)
                });
                quote_spanned! {span=>
                    ::winnow::Parser::take(::winnow::combinator::repeat::<_, _, (), _, _>(0.., (
                        ::winnow::combinator::not(::winnow::combinator::peek(#p)),
                        ::winnow::token::any
                    )))
                }
            }
        }
    }

    /// `until(t)`, `until(t; max: n)` or `until(t; keep: n)` (ADR 31): the
    /// skip to `t`, as a condition on its length or cut to its head.
    fn generate_until(
        &self,
        terminator: &ModelPattern,
        limit: Option<&winnow_grammar_model::parser::UntilLimit>,
        is_lexical: bool,
    ) -> TokenStream {
        let scan = self.generate_skip_to(terminator, is_lexical);
        let Some(limit) = limit else {
            return scan;
        };
        use winnow_grammar_model::parser::UntilKind;
        let span = Span::mixed_site();
        let value = &limit.value;
        let n = quote_spanned! {limit.name.span()=> ::core::convert::identity::<usize>(#value) };
        let set = self
            .scan_terminator(terminator)
            .filter(|s| s.needles() <= 3);
        match limit.kind {
            UntilKind::Max => {
                // The longest needle: one that begins before the end of a
                // stream's window and runs past it may still end the field
                // in time. `line_ending` is two bytes, `\r\n`. A terminator
                // without a scan is parsed at each position, and its own
                // parsers say where they depend on the end.
                let longest = match &set {
                    Some(set) => set
                        .lits
                        .iter()
                        .map(|l| l.len())
                        .chain(set.line_ending.then_some(2))
                        .max()
                        .unwrap_or(1),
                    None => 1,
                };
                quote_spanned! {span=>
                    ::winnow_grammar::rt::until_max(#n, #longest, #scan)
                }
            }
            UntilKind::Keep => {
                // The stream drops a long field only for a terminator of
                // single bytes, which it finds as it reads.
                let skip = match &set {
                    Some(set) if set.class.is_none() && set.lits.iter().all(|l| l.len() == 1) => {
                        let mut bytes: Vec<u8> = set.lits.iter().map(|l| l.as_bytes()[0]).collect();
                        if set.line_ending {
                            bytes.push(b'\n');
                        }
                        let line_ending = set.line_ending;
                        quote_spanned! {span=>
                            {
                                static SKIP: ::winnow_grammar::rt::stream::Skip =
                                    ::winnow_grammar::rt::stream::Skip::new(&[#(#bytes),*], #line_ending);
                                ::core::option::Option::Some(&SKIP)
                            }
                        }
                    }
                    _ => quote_spanned! {span=> ::core::option::Option::None },
                };
                quote_spanned! {span=>
                    ::winnow_grammar::rt::until_keep(#n, #skip, #scan)
                }
            }
        }
    }

    /// The one-pass scan for a terminator of at most three needles: consumes
    /// everything before it and yields that as `&'a str`.
    fn generate_scan(&self, set: &ScanSet) -> TokenStream {
        let rts = self.rts();
        let span = Span::mixed_site();
        if let Some(class) = set.class {
            let class = quote::format_ident!("{}", class, span = span);
            return quote_spanned! {span=>
                #rts::class_not(::winnow_grammar::ascii::AsciiClass::#class, 0)
            };
        }
        match set.needles() {
            0 => quote_spanned! {span=> ::winnow::token::rest },
            1 if set.line_ending => {
                quote_spanned! {span=> #rts::scan_to_line_ending() }
            }
            1 => {
                let lit = &set.lits[0];
                quote_spanned! {span=> #rts::scan_to_literal(#lit) }
            }
            // Every needle one byte: memchr's searcher for them, built once
            // and kept in a `static` of this scan site (ADR 24 §12b).
            n @ (2 | 3) if set.lits.iter().all(|l| l.len() == 1) => {
                let mut bytes: Vec<u8> = set.lits.iter().map(|l| l.as_bytes()[0]).collect();
                if set.line_ending {
                    bytes.push(b'\n');
                }
                let line_ending = set.line_ending;
                let find = if n == 2 {
                    quote_spanned! {span=> ::winnow_grammar::rt::FindBytes2 }
                } else {
                    quote_spanned! {span=> ::winnow_grammar::rt::FindBytes3 }
                };
                quote_spanned! {span=>
                    {
                        static FIND: #find = #find::new(#(#bytes),*);
                        #rts::scan_to_bytes(&FIND, #line_ending)
                    }
                }
            }
            _ => {
                let lits = &set.lits;
                let line_ending = set.line_ending;
                quote_spanned! {span=> #rts::scan_to_any(&[#(#lits),*], #line_ending) }
            }
        }
    }

    /// The terminator of a *character loop*: an element that is one or more
    /// `not(t)` followed by the built-in `any`, as in `(not("\"") any)*`.
    /// Repeated, that element consumes characters up to the first position
    /// where one of the `t` matches, or to the end - which is `until(t₁ | …)`
    /// spelled out, and it can be the same scan instead of three parser calls
    /// per character.
    ///
    /// Only where every `t` is something the scan can find (see
    /// [`scan_terminator`](Self::scan_terminator)), in at most three needles,
    /// and only in a lexical rule: in a syntactic one the element is preceded
    /// by the whitespace skip, so the loop does not stop where the scan would.
    /// A binding or a label anywhere in the element keeps it a loop.
    fn char_loop_scan(&self, element: &ModelPattern, is_lexical: bool) -> Option<ScanSet> {
        if !is_lexical {
            return None;
        }
        let ModelPattern::Group {
            binding: None,
            alts,
            ..
        } = element
        else {
            return None;
        };
        let [(seq, None, None)] = alts.as_slice() else {
            return None;
        };
        // `is_char_class` also settles that `any` is the built-in and not a
        // rule of the grammar's own; `digit` is a class too, but only `any`
        // is "everything else". A class as the terminator is scanned for
        // (`AsciiClass::run_not`).
        let (last, lookaheads) = seq.split_last()?;
        let is_any = matches!(last, ModelPattern::RuleCall { rule_path, binding: None, .. }
            if rule_path.is_ident("any") || (self.is_bytes() && rule_path.is_ident("byte")));
        if lookaheads.is_empty() || !is_any || !self.is_char_class(last) {
            return None;
        }
        let mut terminators = Vec::with_capacity(lookaheads.len());
        for p in lookaheads {
            match p {
                ModelPattern::Not(t, _) if get_inner_binding(t).is_none() => {
                    terminators.push((**t).clone())
                }
                _ => return None,
            }
        }
        self.scan_set_of(&terminators).filter(|s| s.needles() <= 3)
    }

    /// A character loop repeated at least `min` times with no upper bound, as
    /// the text it matched - or `None` if `element` is not one (see
    /// [`char_loop_scan`](Self::char_loop_scan)).
    ///
    /// The first `min` elements run as written, so that `+` fails exactly as
    /// it did, with the same error; the rest is the scan.
    fn char_loop_text(
        &self,
        element: &ModelPattern,
        min: usize,
        max: Option<usize>,
        is_lexical: bool,
    ) -> Option<TokenStream> {
        if max.is_some() {
            return None;
        }
        let set = self.char_loop_scan(element, is_lexical)?;
        let span = Span::mixed_site();
        let scan = self.generate_scan(&set);
        if min == 0 {
            return Some(scan);
        }
        let p = self.generate_parser_expr(element, is_lexical, true);
        Some(quote_spanned! {span=>
            ::winnow::Parser::take((
                ::winnow_grammar::rt::repeat_counting_bounded(#min, ::core::option::Option::Some(#min), #p),
                #scan,
            ))
        })
    }

    /// [`char_loop_text`](Self::char_loop_text) for a repetition pattern.
    fn char_loop_run(&self, p: &ModelPattern, is_lexical: bool) -> Option<TokenStream> {
        match p {
            ModelPattern::Repeat(inner, _) => self.char_loop_text(inner, 0, None, is_lexical),
            ModelPattern::Plus(inner, _) => self.char_loop_text(inner, 1, None, is_lexical),
            ModelPattern::Bounded {
                pattern,
                min,
                max,
                dynamic: None,
                ..
            } => self.char_loop_text(pattern, *min, *max, is_lexical),
            _ => None,
        }
    }

    pub fn generate_rule_call_parser(
        &self,
        rule_path: &syn::Path,
        call_generics: &[syn::Type],
        args: &[Argument],
        is_lexical: bool,
    ) -> TokenStream {
        let span = Span::mixed_site();
        let rule_name = &rule_path.segments.last().unwrap().ident;
        let name_str = rule_name.to_string();

        if self.user_rules.contains(&name_str) {
            // 1. Find the target rule in the grammar
            let target_rule = self
                .grammar
                .rules
                .iter()
                .find(|r| r.name == name_str)
                .unwrap();

            if super::is_template(target_rule) {
                return self.inline_template_call(target_rule, call_generics, args, is_lexical);
            }

            let input_ty = self.input_ty();
            // --- Normal function call for NON-template rules ---
            let fn_name = self.inner_name(&name_str, self.edge_copy());
            if args.is_empty() {
                return quote_spanned! {span=> (|i: &mut #input_ty| #fn_name(i)) };
            } else {
                let arg_exprs = args
                    .iter()
                    .map(|arg| self.generate_argument_expr(arg, is_lexical));
                return quote_spanned! {span=> (|i: &mut #input_ty| #fn_name(i, #(#arg_exprs),*)) };
            }
        }

        // A built-in may fail after its argument matched (`text` on bytes
        // that are not UTF-8): the argument's successes are checked in full.
        self.with_covering(self.covering.get() && args.is_empty(), || {
            self.builtin_call_parser(rule_path, &name_str, call_generics, args, is_lexical)
        })
    }

    /// A call of a template rule: its body inlined, with the parser
    /// parameters and the type parameters substituted (ADR 26).
    fn inline_template_call(
        &self,
        target_rule: &Rule,
        call_generics: &[syn::Type],
        args: &[Argument],
        is_lexical: bool,
    ) -> TokenStream {
        let input_ty = self.input_ty();
        let span = Span::mixed_site();
        // 3b. Parser parameters -> argument patterns
        let arg_patterns: Vec<Option<ModelPattern>> =
            args.iter().map(|arg| arg.pattern().cloned()).collect();
        let mut subst = HashMap::new();
        // A value given to a typed parameter of a template is bound
        // under the parameter's name, before the inlined body that
        // uses it (ADR 26 D2).
        let mut values = TokenStream::new();
        for (param, arg) in target_rule.params.iter().zip(args) {
            match arg {
                Argument::Value(_, e) => {
                    let name = &param.name;
                    let ty = param.ty.as_ref().map(|t| quote! { : #t });
                    values.extend(quote_spanned! {span=>
                        let #name #ty = ::core::clone::Clone::clone(&(#e));
                    });
                }
                Argument::Positional(p) | Argument::Named(_, p) => {
                    subst.insert(param.name.to_string(), p.clone());
                }
            }
        }

        // 3a. Type parameters -> type. Explicitly given ones
        // (`list<u32>(…)`) win; missing ones are inferred from the
        // argument at the same position (`list(item=u32)` -> T = u32).
        // The same convention as syn-grammar's monomorphizer: the i-th
        // type parameter belongs to the i-th parser parameter.
        let mut type_subst = HashMap::new();
        let type_params = target_rule.generics.params.iter().filter_map(|g| match g {
            syn::GenericParam::Type(t) => Some(t.ident.to_string()),
            _ => None,
        });
        for (idx, name) in type_params.enumerate() {
            if let Some(call_ty) = call_generics.get(idx) {
                type_subst.insert(name, call_ty.clone());
            } else if let Some(ty) = arg_patterns
                .get(idx)
                .and_then(|p| p.as_ref())
                .and_then(|p| self.infer_type(p))
            {
                type_subst.insert(name, ty);
            }
        }

        // 4. Clone the rule's AST, substitute parameters and types -
        //    in patterns AND in the action blocks (`Vec::<T>::new()`).
        let mut inlined_variants = target_rule.variants.clone();
        for variant in &mut inlined_variants {
            for step in &mut variant.pattern {
                substitute_pattern(step, &subst, &type_subst);
            }
            // The action block comes without its braces; for the type
            // substitution it is parsed as a block and written back
            // with braces - a block in expression position is valid
            // everywhere the tokens were before.
            let action = &variant.action;
            if let Ok(mut block) = syn::parse2::<syn::Block>(quote::quote!({ #action })) {
                syn::visit_mut::VisitMut::visit_block_mut(&mut TypeSubst(&type_subst), &mut block);
                variant.action = quote::quote!(#block);
            }
        }

        // 5. Compile the inlined parser body directly (incl. type generics in the return type)
        let mut ret_type = target_rule.return_type.clone();
        replace_type(&mut ret_type, &type_subst);

        let combined_lexical = is_lexical || target_rule.is_lexical || target_rule.name == "WS";
        // The inlined rule keeps its own label: what it is called is a
        // property of the rule, not of where it was written out. Inlined
        // into a covered rule it is covered, unless it may fail late.
        let covering = self.covering.get() && !super::edge::fails_late(target_rule);
        let body = self.with_covering(covering, || {
            self.generate_variants_body(
                &inlined_variants,
                &ret_type,
                combined_lexical,
                true,
                target_rule.label.as_deref(),
            )
        });
        let inner_err_type = quote_spanned! {span=> ::winnow::error::ErrMode<__WgEr> };
        let input_var = &self.input_ident; // <-- NEW: use the defined identifier

        quote_spanned! {span=>
            (|#input_var: &mut #input_ty| -> ::winnow::Result<#ret_type, #inner_err_type> {
                #values
                let mut parser = (|#input_var: &mut #input_ty| -> ::winnow::Result<#ret_type, #inner_err_type> {
                    #body
                });
                ::winnow::Parser::parse_next(&mut parser, #input_var)
            })
        }
    }

    /// A call of a built-in, or of a hand-written parser the grammar does not
    /// define.
    fn builtin_call_parser(
        &self,
        rule_path: &syn::Path,
        name_str: &str,
        call_generics: &[syn::Type],
        args: &[Argument],
        is_lexical: bool,
    ) -> TokenStream {
        let input_ty = self.input_ty();
        let rts = self.rts();
        let wgc = self.ctx_ty();
        let span = Span::mixed_site();
        let inner_err_type = quote_spanned! {span=> ::winnow::error::ErrMode<__WgEr> };
        let input_type = quote_spanned! {span=> #input_ty };

        // `raw_ident`'s characters, shared with `ident` - which is
        // `intern(raw_ident)` and nothing else (ADR 18 §1).
        let raw_ident = quote_spanned! {span=>
            #rts::class_or_wide::<#wgc, __WgEr>(
                ::winnow_grammar::ascii::AsciiClass::IDENT,
                |c| c.is_alphanumeric(),
                1,
            )
        };

        // `interner I;` sends `ident` and `intern(…)` to the declared interner
        // instead of the context's - ADR 22.
        let intern_with = |inner: &TokenStream| match &self.grammar.interner {
            Some(ty) if self.is_bytes() => quote_spanned! {span=>
                #rts::intern_declared::<#ty, _, _, _, _>(#inner)
            },
            Some(ty) => quote_spanned! {span=>
                #rts::intern_in::<#ty, _, _, _, _>(#inner)
            },
            None => quote_spanned! {span=> #rts::intern(#inner) },
        };

        let p = match name_str {
            "raw_ident" => raw_ident,
            "ident" => intern_with(&raw_ident),
            // `intern(p)`: the one builtin that takes an argument. The
            // argument is an ordinary pattern, so `intern(until(";"))` and
            // `intern(my_rule)` are the same shape as `intern(string)`.
            // `text(p)`: run `p` and hand back the input it consumed. winnow's
            // `.take()` - the value `p` produced is dropped, the span is not.
            // No allocation: the result borrows the input.
            //
            // Several patterns are a sequence, not several arguments:
            // `text(digit{2} raw_ident)` captures both, and through the
            // ordinary sequence generator, so the whitespace between them is
            // whatever it would be outside the `text`.
            "text" => return self.capture_text(rule_path, args, is_lexical),
            // `bytes(p)`: what `p` consumed, as bytes and unchecked - the
            // byte grammar's `text(p)` without the check (ADR 25 D3). The
            // validator rejects it in a text grammar.
            "bytes" if self.is_bytes() => return self.capture_bytes(rule_path, args, is_lexical),
            // `dec<T>(p)`: the text `p` matched, read as a number.
            //
            // `try_map` rather than winnow's `parse_to`: the latter throws the
            // `FromStr` error away and reports a bare position, so a value too
            // large for `T` would fail without saying why - and saying why is
            // most of the point. `ParseError` turns an external error into its
            // message (`FromExternalError`), so "number too large to fit in
            // target type" arrives intact.
            "dec" => return self.capture_dec(rule_path, call_generics, args, is_lexical),
            "intern" => match args {
                [arg] => {
                    let inner = self.generate_argument_expr(arg, is_lexical);
                    intern_with(&inner)
                }
                _ => {
                    let msg = format!(
                        "`intern` takes exactly one pattern to intern, got {}",
                        args.len()
                    );
                    return syn::Error::new(syn::spanned::Spanned::span(rule_path), msg)
                        .to_compile_error();
                }
            },
            "string" | "char" => self.quoted_literal(name_str),
            // ADR 25 D3: in a byte grammar `any` decodes one character with
            // validation, so an action written for text reads a `char` over
            // bytes too; `byte` is the raw one.
            "any" if self.is_bytes() => quote_spanned! {span=> #rts::char_except(b"") },
            "byte" if self.is_bytes() => {
                quote_spanned! {span=> ::winnow::token::any::<#input_type, #inner_err_type> }
            }
            "any" => quote_spanned! {span=> ::winnow::token::any::<#input_type, #inner_err_type> },
            // A single digit, as opposed to `digit1`'s greedy run of them.
            // Fixed-width numeric formats are written with it and a bounded
            // repetition (`digit{1,2}`), which a greedy terminal cannot express.
            // Tested as a byte rather than decoded as a `char` (`rt::digit`).
            "digit" => quote_spanned! {span=>
                #rts::digit::<#wgc, __WgEr>()
            },
            // One hex digit, for fixed-width hex fields (`hex_digit{2}`), as
            // `digit` is for decimal ones.
            "hex_digit" => quote_spanned! {span=>
                #rts::hex_digit::<#wgc, __WgEr>()
            },
            // The runs of one ASCII class, scanned a word at a time.
            name if ascii_class(name).is_some() => {
                let (class, min) = ascii_class(name).unwrap();
                let class = quote::format_ident!("{}", class, span = span);
                let mut min = proc_macro2::Literal::usize_unsuffixed(min);
                min.set_span(span);
                quote_spanned! {span=>
                    #rts::class::<#wgc, __WgEr>(
                        ::winnow_grammar::ascii::AsciiClass::#class,
                        #min,
                    )
                }
            }
            "line_ending" => {
                quote_spanned! {span=> ::winnow::ascii::line_ending::<#input_type, #inner_err_type> }
            }
            "empty" => quote_spanned! {span=> ::winnow::combinator::empty },
            "eof" => quote_spanned! {span=> ::winnow::combinator::eof },
            // The boundary of the frame this rule is reached from, resolved
            // by the frame check; the check rejects a `frame_end` no frame
            // reaches, so the fallback only keeps the generator total.
            winnow_grammar_model::frame::FRAME_END => return self.frame_end_parser(),
            "u8" | "u16" | "u32" | "u64" | "u128" | "usize" => {
                let ty = quote::format_ident!("{}", name_str, span = span);
                quote_spanned! {span=> ::winnow_grammar::rt::dec_uint::<_, #wgc, #ty, __WgEr> }
            }
            "i8" | "i16" | "i32" | "i64" | "i128" | "isize" => {
                let ty = quote::format_ident!("{}", name_str, span = span);
                quote_spanned! {span=> ::winnow_grammar::rt::dec_int::<_, #wgc, #ty, __WgEr> }
            }
            "f32" | "f64" => {
                let ty = quote::format_ident!("{}", name_str, span = span);
                quote_spanned! {span=> ::winnow::ascii::float::<#input_type, #ty, #inner_err_type> }
            }
            "bool" => quote_spanned! {span=>
                ::winnow::combinator::alt((
                    ::winnow::token::literal("true").map(|_| true),
                    ::winnow::token::literal("false").map(|_| false),
                ))
            },
            _ => self.external_parser_call(rule_path, args, is_lexical),
        };

        // winnow's primitives only report the position. The expectation comes
        // from here - otherwise an `ident` branch would contribute nothing at
        // all to `expected one of: …`.
        match builtin_expectation(name_str) {
            Some(what) => quote_spanned! {span=> ::winnow_grammar::rt::expected(#what, #p) },
            None => p,
        }
    }

    /// `text(p)`: what `p` consumed, as text.
    fn capture_text(
        &self,
        rule_path: &syn::Path,
        args: &[Argument],
        is_lexical: bool,
    ) -> TokenStream {
        let rts = self.rts();
        let span = Span::mixed_site();
        if args.is_empty() {
            let msg = "`text` takes the pattern whose input to capture, and got none";
            return syn::Error::new(syn::spanned::Spanned::span(rule_path), msg).to_compile_error();
        }
        let seq = match pattern_args(args) {
            Ok(seq) => seq,
            Err(e) => return e,
        };
        // A run of a character class already *is* its text, so
        // `text(digit{1,2})` is that run and not a wrapper around it.
        // Taking it twice measured ~3 ns more on the 1BRC temperature.
        if let [only] = &seq[..] {
            if self.is_text_run(only) {
                return self.generate_parser_expr(only, is_lexical, false);
            }
            // So is a character loop, once it is a scan - of bytes,
            // in a byte grammar, which are checked as they become
            // text.
            if let Some(run) = self.char_loop_run(only, is_lexical) {
                if self.is_bytes() {
                    return quote_spanned! {span=> #rts::text(#run) };
                }
                return run;
            }
            // And so is `until(t)`: its skip yields what it consumed.
            if let Some(skip) = self.until_run(only, is_lexical) {
                if self.is_bytes() {
                    return quote_spanned! {span=> #rts::text(#skip) };
                }
                return skip;
            }
        }
        let inner = self.generate_sequence_parser(&seq, is_lexical, true);
        if self.is_bytes() {
            // ADR 25 D3: checked where it becomes text.
            quote_spanned! {span=> #rts::text(::winnow::Parser::take(#inner)) }
        } else {
            quote_spanned! {span=> ::winnow::Parser::take(#inner) }
        }
    }

    /// `bytes(p)`: what `p` consumed, as bytes and unchecked.
    fn capture_bytes(
        &self,
        rule_path: &syn::Path,
        args: &[Argument],
        is_lexical: bool,
    ) -> TokenStream {
        let span = Span::mixed_site();
        if args.is_empty() {
            let msg = "`bytes` takes the pattern whose input to capture, and got none";
            return syn::Error::new(syn::spanned::Spanned::span(rule_path), msg).to_compile_error();
        }
        let seq = match pattern_args(args) {
            Ok(seq) => seq,
            Err(e) => return e,
        };
        if let [only] = &seq[..]
            && !self.loop_needs_check(only)
            && let Some(run) = self.char_loop_run(only, is_lexical)
        {
            return run;
        }
        if let [only] = &seq[..]
            && let Some(skip) = self.until_run(only, is_lexical)
        {
            return skip;
        }
        let inner = self.generate_sequence_parser(&seq, is_lexical, true);
        quote_spanned! {span=> ::winnow::Parser::take(#inner) }
    }

    /// `until(t)` with nothing bound inside: the skip already yields the
    /// bytes it consumed, so `bytes(until(t))` is that skip and not a
    /// `take` around it. The `take` would cut the input a second time with
    /// winnow's checked `split_at`, whose bounds check the scan's own end
    /// (a hit or the input's length) never needs (Nikaia #3550).
    fn until_run(&self, p: &ModelPattern, is_lexical: bool) -> Option<TokenStream> {
        match p {
            ModelPattern::Until {
                binding: None,
                pattern,
                limit,
                ..
            } => Some(self.generate_until(pattern, limit.as_ref(), is_lexical)),
            _ => None,
        }
    }

    /// `dec<T>(p)`: the text `p` matched, read as a number.
    fn capture_dec(
        &self,
        rule_path: &syn::Path,
        call_generics: &[syn::Type],
        args: &[Argument],
        is_lexical: bool,
    ) -> TokenStream {
        let rts = self.rts();
        let span = Span::mixed_site();
        if args.is_empty() {
            let msg = "`dec` takes the pattern whose text to read, and got none";
            return syn::Error::new(syn::spanned::Spanned::span(rule_path), msg).to_compile_error();
        }
        let seq = match pattern_args(args) {
            Ok(seq) => seq,
            Err(e) => return e,
        };
        // As in `text`: a run is its own text, so it is read as it
        // stands rather than taken a second time.
        let run = match &seq[..] {
            [only] if self.is_text_run(only) => {
                Some(self.generate_parser_expr(only, is_lexical, false))
            }
            [only] => self.char_loop_run(only, is_lexical),
            _ => None,
        };
        let taken = run.unwrap_or_else(|| {
            let inner = self.generate_sequence_parser(&seq, is_lexical, true);
            quote_spanned! {span=> ::winnow::Parser::take(#inner) }
        });
        // A run of one class records nothing on the way, so there is nothing
        // to keep from competing with the number's own error.
        let dec = match &seq[..] {
            [only] if self.is_class_run(only, is_lexical) => "dec_run",
            _ => "dec",
        };
        let dec = quote::format_ident!("{}", dec, span = span);
        match call_generics.first() {
            // The byte driver's `dec` also names what `p` yields.
            Some(ty) if self.is_bytes() => quote_spanned! {span=>
                #rts::#dec::<_, #ty, _, _, _>(#taken)
            },
            Some(ty) => quote_spanned! {span=>
                #rts::#dec::<_, #ty, _, _>(#taken)
            },
            None => quote_spanned! {span=> #rts::#dec(#taken) },
        }
    }

    /// `string` and `char`: a quoted literal and its escapes; in a byte
    /// grammar decoded from the bytes with validation (ADR 25 D3).
    fn quoted_literal(&self, name: &str) -> TokenStream {
        let rts = self.rts();
        let span = Span::mixed_site();
        match name {
            "string" if self.is_bytes() => quote_spanned! {span=>
                 delimited(
                    '"',
                    #rts::text(::winnow::ascii::take_escaped(
                        ::winnow::token::none_of(['\\', '"']),
                        '\\',
                        ::winnow::token::one_of(['\\', '"'])
                    )),
                    '"'.context(::winnow::error::StrContext::Expected(::winnow::error::StrContextValue::CharLiteral('"')))
                )
            },
            // In a byte grammar the character is decoded, with validation,
            // from the bytes (ADR 25 D3); the escapes are the same.
            "char" if self.is_bytes() => quote_spanned! {span=>
                delimited(
                    '\'',
                    alt((
                        ::winnow::combinator::preceded('\\', #rts::char_except(b"")).map(|c| {
                             match c {
                                'n' => '\n',
                                'r' => '\r',
                                't' => '\t',
                                '\\' => '\\',
                                '\'' => '\'',
                                '\"' => '\"',
                                '0' => '\0',
                                _ => c // fallback
                             }
                        }),
                        #rts::char_except(b"\\'")
                    )),
                    '\''.context(::winnow::error::StrContext::Expected(::winnow::error::StrContextValue::CharLiteral('\'')))
                )
            },
            "string" => quote_spanned! {span=>
                 delimited(
                    '"',
                    ::winnow::ascii::take_escaped(
                        ::winnow::token::none_of(['\\', '"']),
                        '\\',
                        ::winnow::token::one_of(['\\', '"'])
                    ),
                    '"'.context(::winnow::error::StrContext::Expected(::winnow::error::StrContextValue::CharLiteral('"')))
                )
            },
            "char" => quote_spanned! {span=>
                delimited(
                    '\'',
                    alt((
                        ::winnow::combinator::preceded('\\', ::winnow::token::any).map(|c| {
                             match c {
                                'n' => '\n',
                                'r' => '\r',
                                't' => '\t',
                                '\\' => '\\',
                                '\'' => '\'',
                                '\"' => '\"',
                                '0' => '\0',
                                _ => c // fallback
                             }
                        }),
                        ::winnow::token::none_of(['\\', '\''])
                    )),
                    '\''.context(::winnow::error::StrContext::Expected(::winnow::error::StrContextValue::CharLiteral('\'')))
                )
            },
            _ => unreachable!("only `string` and `char` are quoted literals"),
        }
    }

    /// The boundary of the frame this rule is reached from, resolved
    /// by the frame check; the check rejects a `frame_end` no frame
    /// reaches, so the fallback only keeps the generator total.
    ///
    /// The single-byte literal is not wrapped in the expectation; the
    /// fallback is.
    fn frame_end_parser(&self) -> TokenStream {
        let rts = self.rts();
        let span = Span::mixed_site();
        let b = self.current_boundary.borrow().clone().unwrap_or_default();
        if let [byte] = b.as_bytes()
            && byte.is_ascii()
        {
            return quote_spanned! {span=> #rts::lit_byte(#byte, #b, ::core::option::Option::None) };
        }
        let p = quote_spanned! {span=>
            literal(#b)
                .context(::winnow::error::StrContext::Expected(::winnow::error::StrContextValue::StringLiteral(#b)))
        };
        match builtin_expectation(winnow_grammar_model::frame::FRAME_END) {
            Some(what) => quote_spanned! {span=> ::winnow_grammar::rt::expected(#what, #p) },
            None => p,
        }
    }

    /// A parser the grammar names but does not define: a hand-written one,
    /// called as it stands.
    fn external_parser_call(
        &self,
        rule_path: &syn::Path,
        args: &[Argument],
        is_lexical: bool,
    ) -> TokenStream {
        let input_ty = self.input_ty();
        let span = Span::mixed_site();
        if args.is_empty() {
            // A hand-written parser returns `ParseError` whatever the
            // grammar's error type is; the fast pass drops it, and
            // says so first, so that the parser need not build one
            // (`ParseError::from_input`).
            quote_spanned! {span=> (|i: &mut #input_ty| {
                let outer = ::core::mem::replace(&mut ::winnow_grammar::Ctx::cx_mut(&mut i.state).diagnosing, <__WgEr as ::winnow_grammar::Diagnostics>::RECORDING);
                let r = ::winnow::Parser::parse_next(&mut #rule_path, i);
                ::winnow_grammar::Ctx::cx_mut(&mut i.state).diagnosing = outer;
                r.map_err(|e| ::winnow::error::ErrMode::Backtrack(<__WgEr as ::winnow_grammar::Diagnostics>::from_parse_error(e)))
            }) }
        } else {
            let arg_exprs = args
                .iter()
                .map(|arg| self.generate_argument_expr(arg, is_lexical));
            quote_spanned! {span=> (|i: &mut #input_ty| {
                let outer = ::core::mem::replace(&mut ::winnow_grammar::Ctx::cx_mut(&mut i.state).diagnosing, <__WgEr as ::winnow_grammar::Diagnostics>::RECORDING);
                let r = #rule_path(i, #(#arg_exprs),*);
                ::winnow_grammar::Ctx::cx_mut(&mut i.state).diagnosing = outer;
                r.map_err(|e| ::winnow::error::ErrMode::Backtrack(<__WgEr as ::winnow_grammar::Diagnostics>::from_parse_error(e)))
            }) }
        }
    }

    /// Does this pattern match exactly one character of a built-in class?
    ///
    /// A repetition of one is a **run** of characters, and a run is text. The
    /// `{n,m}` syntax is borrowed from regular expressions, where `\d{1,2}`
    /// matches text and not a list of characters, and a `Vec<char>` there is
    /// a copy of input the parser already walked over. Every other repetition
    /// yields its elements, because those are values the parser built.
    ///
    /// The list is written out rather than read off the built-in table,
    /// because the property is not "yields a `char`". `char` yields one and
    /// is **not** here: it parses a character *literal*, so `'\n'` is four
    /// characters of input and one of value - its text and its value are
    /// different things, and taking the text would hand back the escape
    /// rather than what it stands for. A new built-in belongs here only if it
    /// consumes exactly one character and yields that character unchanged.
    ///
    /// Shadowing counts: a grammar that defines its own `digit` means that
    /// one, and it is a rule like any other.
    fn is_char_class(&self, p: &ModelPattern) -> bool {
        const CHAR_CLASSES: &[&str] = &["digit", "hex_digit", "any", "byte"];
        let ModelPattern::RuleCall {
            rule_path, args, ..
        } = p
        else {
            return false;
        };
        if !args.is_empty() {
            return false;
        }
        let Some(name) = rule_path.get_ident().map(|i| i.to_string()) else {
            return false;
        };
        if self.user_rules.contains(&name) {
            return false;
        }
        CHAR_CLASSES.contains(&name.as_str())
    }

    /// The ASCII class of a one-character built-in a run of which is that
    /// class's run (`digit`, `hex_digit`), and what it expects - or `None`
    /// for anything else, a grammar's own `digit` included.
    fn class_run_of(&self, p: &ModelPattern) -> Option<(&'static str, &'static str)> {
        let ModelPattern::RuleCall {
            rule_path,
            generics,
            args,
            binding: None,
            ..
        } = p
        else {
            return None;
        };
        if !args.is_empty() || !generics.is_empty() {
            return None;
        }
        let name = rule_path.get_ident()?.to_string();
        if self.user_rules.contains(&name) {
            return None;
        }
        Some((char_run_class(&name)?, builtin_expectation(&name)?))
    }

    /// Whether `p` is one scan over an ASCII class: `digit1`, or `digit+`
    /// where no trivia is skipped between the digits.
    fn is_class_run(&self, p: &ModelPattern, is_lexical: bool) -> bool {
        match p {
            ModelPattern::RuleCall {
                rule_path,
                args,
                binding: None,
                ..
            } => rule_path.get_ident().is_some_and(|name| {
                let name = name.to_string();
                args.is_empty() && !self.user_rules.contains(&name) && ascii_class(&name).is_some()
            }),
            ModelPattern::Plus(inner, _) | ModelPattern::Repeat(inner, _) => {
                is_lexical && self.class_run_of(inner).is_some()
            }
            _ => false,
        }
    }

    /// The built-in `any`, as opposed to a class of ASCII characters.
    fn is_any(p: &ModelPattern) -> bool {
        matches!(p, ModelPattern::RuleCall { rule_path, .. } if rule_path.is_ident("any"))
    }

    /// The built-in `byte` of a byte grammar.
    fn is_byte(p: &ModelPattern) -> bool {
        matches!(p, ModelPattern::RuleCall { rule_path, .. } if rule_path.is_ident("byte"))
    }

    /// Whether the scan of a character loop over `p` skips bytes that `any`
    /// would have checked: a loop of `any` in a byte grammar, which has to
    /// check what it scanned (ADR 25 D3).
    fn loop_needs_check(&self, p: &ModelPattern) -> bool {
        if !self.is_bytes() {
            return false;
        }
        let elem = match p {
            ModelPattern::Repeat(inner, _) | ModelPattern::Plus(inner, _) => inner,
            ModelPattern::Bounded { pattern, .. } => pattern,
            other => return Self::loop_element_ends_in_any(other),
        };
        Self::loop_element_ends_in_any(elem)
    }

    fn loop_element_ends_in_any(elem: &ModelPattern) -> bool {
        match elem {
            ModelPattern::Group { alts, .. } => alts
                .first()
                .and_then(|(seq, _, _)| seq.last())
                .is_some_and(Self::is_any),
            _ => false,
        }
    }

    /// A run that already is text: any character run in a text grammar, and
    /// in a byte grammar a run of digits - a run of `any` is bytes there.
    fn is_text_run(&self, p: &ModelPattern) -> bool {
        if !self.is_char_run(p) {
            return false;
        }
        if !self.is_bytes() {
            return true;
        }
        match p {
            ModelPattern::Repeat(inner, _) | ModelPattern::Plus(inner, _) => {
                !Self::is_any(inner) && !Self::is_byte(inner)
            }
            ModelPattern::Bounded { pattern, .. } => {
                !Self::is_any(pattern) && !Self::is_byte(pattern)
            }
            _ => false,
        }
    }

    /// A repetition whose element is a character class - the patterns that
    /// yield `&'a str` rather than their elements. `text(..)` and `dec(..)`
    /// over one of these have nothing to add: the run is already the text.
    fn is_char_run(&self, p: &ModelPattern) -> bool {
        match p {
            ModelPattern::Repeat(inner, _) | ModelPattern::Plus(inner, _) => {
                self.is_char_class(inner)
            }
            ModelPattern::Bounded { pattern, .. } => self.is_char_class(pattern),
            _ => false,
        }
    }

    /// `x*`, `x+` and `x{n,m}`: one generator, three spellings of the bounds.
    ///
    /// What it yields depends on what is repeated and on whether anyone named
    /// it. A run of characters ([`is_char_class`](Self::is_char_class)) is the
    /// text it matched - in a syntactic rule that includes the whitespace
    /// between the elements, because that is what the parser consumed, which
    /// is one more reason a numeric run belongs in a lexical rule. Anything
    /// else yields its elements. A repetition nobody named yields nothing and
    /// collects nothing either way.
    fn generate_repetition(
        &self,
        inner: &ModelPattern,
        min: usize,
        max: Option<usize>,
        is_lexical: bool,
        is_discarded: bool,
    ) -> TokenStream {
        let span = Span::mixed_site();
        let max_ts = match max {
            Some(m) => quote_spanned! {span=> ::core::option::Option::Some(#m) },
            None => quote_spanned! {span=> ::core::option::Option::None },
        };
        self.generate_repetition_with(
            inner,
            Some((min, max)),
            quote_spanned! {span=> #min },
            max_ts,
            is_lexical,
            is_discarded,
        )
    }

    /// [`generate_repetition`](Self::generate_repetition) with the bounds as
    /// expressions, `min: usize` and `max: Option<usize>`. `fixed` is the
    /// bounds when they are literals, which is when a character loop may be
    /// a scan.
    fn generate_repetition_with(
        &self,
        inner: &ModelPattern,
        fixed: Option<(usize, Option<usize>)>,
        min: TokenStream,
        max: TokenStream,
        is_lexical: bool,
        is_discarded: bool,
    ) -> TokenStream {
        let ws = self.ws();
        let input_ty = self.input_ty();
        let span = Span::mixed_site();
        // A character loop nobody looks at is a scan. One that is bound still
        // collects its elements, which is what its type says it does; under
        // `text(…)` it is taken as a scan there.
        if let (true, Some((fmin, fmax))) = (is_discarded, fixed)
            && let Some(run) = self.char_loop_text(inner, fmin, fmax, is_lexical)
        {
            if self.is_bytes() && Self::loop_element_ends_in_any(inner) {
                return quote_spanned! {span=> ::winnow::Parser::void(::winnow_grammar::rt::bytes::text(#run)) };
            }
            return quote_spanned! {span=> ::winnow::Parser::void(#run) };
        }
        if is_lexical
            && let Some((fmin @ (0 | 1), None)) = fixed
            && let Some((class, what)) = self.class_run_of(inner)
        {
            // `digit+` is `digit1`: one word scan, not a call per digit.
            let rts = self.rts();
            let class = quote::format_ident!("{}", class, span = span);
            let mut run = quote_spanned! {span=>
                #rts::class(::winnow_grammar::ascii::AsciiClass::#class, #fmin)
            };
            if fmin == 1 {
                // The expectation the first element's failure gave.
                run = quote_spanned! {span=> ::winnow_grammar::rt::expected(#what, #run) };
            }
            if is_discarded {
                return quote_spanned! {span=> ::winnow::Parser::void(#run) };
            }
            return run;
        }
        let p = self.generate_parser_expr(inner, is_lexical, is_discarded);
        let elem = if is_lexical || self.ws_empty {
            quote_spanned! {span=> #p }
        } else {
            // `WS` is a function and `preceded` wants a parser.
            quote_spanned! {span=> ::winnow::combinator::preceded(|i: &mut #input_ty| ::winnow_grammar::rt::skip_trivia(#ws, i), #p) }
        };
        let counting = quote_spanned! {span=> ::winnow_grammar::rt::repeat_counting_bounded(#min, #max, #elem) };
        if is_discarded {
            // `take` and throw the slice away, rather than `.map(|_| ())` over
            // the same loop. Both discard the count and both run element for
            // element, but the mapped form measured **2.7x** the taken one on
            // 200_000 digits (500 us against 184; `benches/repetition.rs`),
            // so the cheaper spelling of "nothing" is the one that also
            // produces a value.
            quote_spanned! {span=> ::winnow::Parser::void(::winnow::Parser::take(#counting)) }
        } else if self.is_char_class(inner) {
            // A run of digits is text in a byte grammar too (ADR 25 D2); a
            // run of `any` there is checked text, as `any` is a checked
            // character, and a run of `byte` is bytes.
            if self.is_bytes() && Self::is_any(inner) {
                quote_spanned! {span=> ::winnow_grammar::rt::bytes::text(::winnow::Parser::take(#counting)) }
            } else if self.is_bytes() && !Self::is_byte(inner) {
                quote_spanned! {span=> ::winnow_grammar::rt::bytes::ascii_run(::winnow::Parser::take(#counting)) }
            } else {
                quote_spanned! {span=> ::winnow::Parser::take(#counting) }
            }
        } else if let Some(list) = &self.grammar.collect {
            // `collect L;`: the same loop, into `L<_>` (SYNTAX.md, *Collections*).
            quote_spanned! {span=> ::winnow_grammar::rt::repeat_collecting_bounded::<#list<_>, _, _, _, _, _>(#min, #max, #elem) }
        } else {
            quote_spanned! {span=> ::winnow_grammar::rt::repeat_recording_bounded(#min, #max, #elem) }
        }
    }

    /// The parser for `pattern` - in a grammar that tracks edges, wrapped in
    /// `rt::edge` at every level (ADR 27 §3).
    pub fn generate_parser_expr(
        &self,
        pattern: &ModelPattern,
        is_lexical: bool,
        is_discarded: bool,
    ) -> TokenStream {
        let p = self.parser_expr_node(pattern, is_lexical, is_discarded);
        self.edge(p, Some(pattern))
    }

    fn parser_expr_node(
        &self,
        pattern: &ModelPattern,
        is_lexical: bool,
        is_discarded: bool,
    ) -> TokenStream {
        let span = Span::mixed_site();
        match pattern {
            ModelPattern::SpanBinding(inner, _, _) => {
                let p = self.generate_parser_expr(inner, is_lexical, false);
                quote_spanned! {span=> #p.with_span().map(|(v, _)| v) }
            }
            // `if(cond)` (ADR 26 D4): evaluated where the parser gets here.
            ModelPattern::Guard { cond, message, .. } => self.guard_parser(cond, message.as_ref()),
            ModelPattern::RuleCall {
                rule_path,
                generics,
                args,
                ..
            } => self.generate_rule_call_parser(rule_path, generics, args, is_lexical),
            ModelPattern::Lit { lit, .. } => self.lit_parser(lit),
            ModelPattern::Group { alts, .. } => self.group_parser(alts, is_lexical, is_discarded),
            ModelPattern::Optional(inner, _) => {
                let p = self
                    .in_repetition(|| self.generate_parser_expr(inner, is_lexical, is_discarded));
                quote_spanned! {span=> ::winnow_grammar::rt::opt_recording(#p) }
            }
            ModelPattern::Repeat(inner, _span) => self.in_repetition(|| {
                self.generate_repetition(inner, 0, None, is_lexical, is_discarded)
            }),
            ModelPattern::Plus(inner, _span) => self.in_repetition(|| {
                self.generate_repetition(inner, 1, None, is_lexical, is_discarded)
            }),
            ModelPattern::Bounded {
                pattern,
                dynamic: Some(d),
                ..
            } => self.dynamic_repetition(pattern, d, is_lexical, is_discarded),
            ModelPattern::Bounded {
                pattern, min, max, ..
            } => self.in_repetition(|| {
                self.generate_repetition(pattern, *min, *max, is_lexical, is_discarded)
            }),
            ModelPattern::Parenthesized(inner, _) => {
                self.generate_delimited_expr(inner, "(", ")", is_lexical, is_discarded)
            }
            ModelPattern::Bracketed(inner, _) => {
                self.generate_delimited_expr(inner, "[", "]", is_lexical, is_discarded)
            }
            ModelPattern::Braced(inner, _) => {
                self.generate_delimited_expr(inner, "{", "}", is_lexical, is_discarded)
            }
            ModelPattern::Cut(_) => {
                let input_ty = self.input_ty();
                if self.generic_ctx {
                    quote_spanned! {span=> (|i: &mut #input_ty| ::winnow_grammar::rt::commit(i)) }
                } else {
                    quote_spanned! {span=> (|i: &mut #input_ty| ::winnow_grammar::rt::recorded_commit(i)) }
                }
            }
            ModelPattern::Recover {
                body, sync, make, ..
            } => self.with_covering(false, || {
                self.recover_parser(body, sync, make.as_deref(), is_lexical)
            }),
            // Unbound, what `peek` matched is never read either.
            // What lookahead matched lies past where it stops: checked in
            // full wherever it stands (`edge::covered_rules`).
            ModelPattern::Peek(inner, _, _) => {
                let p = self.with_covering(false, || {
                    self.generate_parser_expr(inner, is_lexical, is_discarded)
                });
                quote_spanned! {span=>
                    ::winnow_grammar::rt::lookahead(::winnow::combinator::peek(#p))
                }
            }
            // What `not` matched is never read: its alternatives may differ.
            ModelPattern::Not(inner, _) => {
                let p = self
                    .with_covering(false, || self.generate_parser_expr(inner, is_lexical, true));
                quote_spanned! {span=>
                    ::winnow_grammar::rt::lookahead(::winnow::combinator::not(#p))
                }
            }
            ModelPattern::Until { pattern, limit, .. } => {
                self.generate_until(pattern, limit.as_ref(), is_lexical)
            }
            ModelPattern::Count { pattern, .. } => self.count_parser(pattern, is_lexical),
            ModelPattern::Fold { .. } => self.fold_parser(pattern, is_lexical),
            ModelPattern::Fail { message, .. } => match message {
                Some(msg) => quote_spanned! {span=> ::winnow_grammar::rt::fail(#msg) },
                None => quote_spanned! {span=> ::winnow_grammar::rt::fail("Explicit failure") },
            },
            ModelPattern::LexicalScope(inner, _) => {
                // Lexical block implies strict parsing.
                // It does NOT consume whitespace before it starts (unless in a sequence where previous element added it).
                self.generate_parser_expr(inner, true, is_discarded)
            }
            ModelPattern::SpacedScope(inner, _) => {
                // Spaced block implies loose parsing.
                self.generate_parser_expr(inner, false, is_discarded)
            }
        }
    }

    /// `if(cond)` (ADR 26 D4): the condition is evaluated where the parser
    /// gets here; on failure the message, or else the condition as written.
    fn guard_parser(&self, cond: &syn::Expr, message: Option<&String>) -> TokenStream {
        let input_ty = self.input_ty();
        let span = Span::mixed_site();
        let what = match message {
            Some(m) => m.clone(),
            None => format!("`{}`", quote!(#cond)),
        };
        quote_spanned! {span=>
            (|i: &mut #input_ty| ::winnow_grammar::rt::guard(i, #cond, #what))
        }
    }

    /// A group: its one alternative as a sequence, or all of them as an `alt`.
    /// A discarded group's alternatives may yield different values (`x:any |
    /// ":"` is a `char` and a `&str`), which `alt` cannot join, so each is
    /// voided first: nobody looks at the value.
    fn group_parser(
        &self,
        alts: &[(Vec<ModelPattern>, Option<TokenStream>, Option<String>)],
        is_lexical: bool,
        is_discarded: bool,
    ) -> TokenStream {
        let span = Span::mixed_site();
        if alts.len() == 1 {
            self.generate_sequence_parser(&alts[0].0, is_lexical, is_discarded)
        } else {
            let alts: Vec<TokenStream> = alts
                .iter()
                .map(|(seq, _, _)| {
                    let p = self.generate_sequence_parser(seq, is_lexical, is_discarded);
                    if is_discarded {
                        quote_spanned! {span=> ::winnow::Parser::void(#p) }
                    } else {
                        p
                    }
                })
                .collect();
            alt_of(alts)
        }
    }

    /// `recover(body, sync)`: the body, or - when it fails - a skip to the
    /// synchronization point and the point itself. With `make`, the closure
    /// of `recover(body, sync, |e, at| …)`, the value of a failed body is
    /// what it returns (`rt::recover_with`).
    fn recover_parser(
        &self,
        body: &ModelPattern,
        sync: &ModelPattern,
        make: Option<&syn::Expr>,
        is_lexical: bool,
    ) -> TokenStream {
        let span = Span::mixed_site();
        let body_parser = self.generate_parser_expr(body, is_lexical, false);
        // What the synchronization point matched is never read.
        let sync_parser = self.generate_parser_expr(sync, is_lexical, true);
        // Skipping to the synchronization point is the expensive half of
        // recovery: it is what runs over the broken region, and it is
        // reached exactly when a file has many errors.
        let skip = self.edge(self.generate_skip_to(sync, is_lexical), None);
        use winnow_grammar_model::recover::{cuts, tells_apart};
        let (recover, recovers) = if !cuts(self.grammar, body) {
            ("recover_recording", quote! { Backtracks })
        } else if !tells_apart(self.grammar, body) {
            ("recover_cut", quote! { Cuts })
        } else {
            ("recover_noted", quote! { NotedCuts })
        };
        // Whether the fast pass keeps the cut stash (`rt::recorded_commit`).
        let books = self.generic_ctx.then(|| quote! { true });
        let books = books.unwrap_or_else(|| quote! { false });
        if let Some(make) = make {
            let input = &self.input_ident;
            let input_ty = self.input_ty();
            let rule = self.current_rule.borrow().clone();
            // The body a second time, over the diagnosing engine's error: an
            // alias in the closure's block stands for the rule's `__WgEr`,
            // which the body's code names. The closure is called where
            // `input` is the parse's, as in an action, and through a function
            // whose bound gives its parameters their types.
            return quote_spanned! {span=>
                ::winnow_grammar::rt::recover_with(
                    #body_parser,
                    |#input: &mut #input_ty| -> ::winnow::Result<_, ::winnow::error::ErrMode<::winnow_grammar::ParseError>> {
                        #[allow(dead_code, non_camel_case_types)]
                        type __WgEr = ::winnow_grammar::ParseError;
                        (#body_parser).parse_next(#input)
                    },
                    #skip,
                    #sync_parser,
                    |__error, __range, #input: &#input_ty| {
                        let _ = #input;
                        ::winnow_grammar::rt::made_by(#make, __error, __range)
                    },
                    ::winnow_grammar::rt::Recovers::#recovers,
                    #books,
                    #rule,
                )
            };
        }
        let books = (recover != "recover_recording").then(|| quote! { #books, });
        let recover = quote::format_ident!("{}", recover, span = span);
        quote_spanned! {span=>
            ::winnow_grammar::rt::#recover(
                #body_parser,
                #skip,
                #sync_parser,
                #books
            )
        }
    }

    /// `count(p)`: how many times `p` matches, skipping trivia before each
    /// match outside a lexical rule.
    fn count_parser(&self, pattern: &ModelPattern, is_lexical: bool) -> TokenStream {
        let ws = self.ws();
        let input_ty = self.input_ty();
        let span = Span::mixed_site();
        // Only the matches are counted; their values are never read.
        let p = self.generate_parser_expr(pattern, is_lexical, true);
        if !is_lexical && !self.ws_empty {
            quote_spanned! {span=> ::winnow_grammar::rt::repeat_counting(0, ::winnow::combinator::preceded(|i: &mut #input_ty| ::winnow_grammar::rt::skip_trivia(#ws, i), #p)) }
        } else {
            quote_spanned! {span=> ::winnow_grammar::rt::repeat_counting(0, #p) }
        }
    }

    /// A literal: one ASCII byte compared as a byte (ADR 24 §8a), any other
    /// literal matched as text with what it expected on failure.
    fn lit_parser(&self, lit: &syn::Lit) -> TokenStream {
        let rts = self.rts();
        let span = Span::mixed_site();
        // One ASCII byte: compared as a byte in the fast pass
        // (ADR 24 §8a).
        let one_byte = match lit {
            syn::Lit::Str(s) => {
                let v = s.value();
                (v.len() == 1 && v.as_bytes()[0].is_ascii()).then(|| (v.as_bytes()[0], None))
            }
            syn::Lit::Char(c) => c
                .value()
                .is_ascii()
                .then(|| (c.value() as u8, Some(c.value()))),
            _ => None,
        };
        if let Some((byte, char_lit)) = one_byte {
            let text = (byte as char).to_string();
            let char_lit = match char_lit {
                Some(c) => quote_spanned! {span=> ::core::option::Option::Some(#c) },
                None => quote_spanned! {span=> ::core::option::Option::None },
            };
            return quote_spanned! {span=> #rts::lit_byte(#byte, #text, #char_lit) };
        }
        // Pure literal, no ws wrapping
        match lit {
            syn::Lit::Str(_) => {
                quote_spanned! {span=>
                    literal(#lit)
                        .context(::winnow::error::StrContext::Expected(::winnow::error::StrContextValue::StringLiteral(#lit)))
                }
            }
            syn::Lit::Char(_) => {
                quote_spanned! {span=>
                    literal(#lit)
                        .context(::winnow::error::StrContext::Expected(::winnow::error::StrContextValue::CharLiteral(#lit)))
                }
            }
            _ => quote_spanned! {span=> literal(#lit) },
        }
    }

    /// A repetition with computed bounds (ADR 26 D3): the bounds are
    /// evaluated where the parser gets here, then the same loop as a
    /// literal bound's, without the scans a literal bound allows.
    fn dynamic_repetition(
        &self,
        pattern: &ModelPattern,
        d: &DynBounds,
        is_lexical: bool,
        is_discarded: bool,
    ) -> TokenStream {
        let input_ty = self.input_ty();
        let span = Span::mixed_site();
        // Computed bounds (ADR 26 D3): evaluated where the parser
        // gets here, then the same loop as a literal bound's, without
        // the scans a literal bound allows.
        let lo = &d.min;
        let bounds = match &d.max {
            DynMax::Exact => quote_spanned! {span=>
                { let __n = #lo; ::winnow_grammar::rt::bounds(__n, ::core::option::Option::Some(__n)) }
            },
            DynMax::Open => quote_spanned! {span=>
                ::winnow_grammar::rt::bounds(#lo, ::core::option::Option::None::<usize>)
            },
            DynMax::To(hi) => quote_spanned! {span=>
                ::winnow_grammar::rt::bounds(#lo, ::core::option::Option::Some(#hi))
            },
        };
        let rep = self.generate_repetition_with(
            pattern,
            None,
            quote_spanned! {span=> __lo },
            quote_spanned! {span=> __hi },
            is_lexical,
            is_discarded,
        );
        quote_spanned! {span=>
            (|i: &mut #input_ty| match #bounds {
                ::core::option::Option::Some((__lo, __hi)) => ::winnow::Parser::parse_next(&mut #rep, i),
                ::core::option::Option::None => ::core::result::Result::Err(
                    ::winnow::error::ErrMode::Backtrack(<__WgEr as ::winnow::error::ParserError<_>>::from_input(i)),
                ),
            })
        }
    }

    /// `fold(...)`: the bounded form when it has a `sep`, a `min`, a `max` or
    /// computed bounds, else the recording fold - in place when the step
    /// takes its accumulator `&mut`, the `par_fold` one when it has a merge.
    fn fold_parser(&self, fold: &ModelPattern, is_lexical: bool) -> TokenStream {
        let ws = self.ws();
        let input_ty = self.input_ty();
        let span = Span::mixed_site();
        let ModelPattern::Fold {
            pattern,
            init,
            step,
            merge,
            sep,
            min,
            max,
            computed,
            ..
        } = fold
        else {
            unreachable!("fold_parser on a non-fold pattern")
        };
        let p = self.generate_parser_expr(pattern, is_lexical, false);
        // Whether an item can match the empty input: only where none can is
        // the fold's zero-progress guard left out (`rt::fold_recording`).
        let may_be_empty =
            !winnow_grammar_model::analysis::always_consumes(pattern, &self.consuming_rules);
        let p = if is_lexical || self.ws_empty {
            p
        } else {
            quote_spanned! {span=> ::winnow::combinator::preceded(|i: &mut #input_ty| ::winnow_grammar::rt::skip_trivia(#ws, i), #p) }
        };
        // The fold of a `par_fold` rule leaves a trail for the replay
        // of a failed fast pass (`rt::entry_framed`).
        // A step whose accumulator is written `&mut` changes it in
        // place (ADR 24 §11); any other step takes and returns it.
        let in_place = matches!(
            &**step,
            syn::Expr::Closure(c) if matches!(
                c.inputs.first(),
                Some(syn::Pat::Type(t)) if matches!(&*t.ty, syn::Type::Reference(r) if r.mutability.is_some())
            )
        );
        // `sep`, `min` and `max` (never on a `par_fold`, which the
        // parser refuses) take the bounded form.
        if sep.is_some() || *min > 0 || max.is_some() || computed.is_some() {
            let fold = if in_place {
                quote_spanned! {span=> ::winnow_grammar::rt::fold_in_place_bounded }
            } else {
                quote_spanned! {span=> ::winnow_grammar::rt::fold_bounded }
            };
            let sep = match sep {
                Some(sep) => {
                    let q = self.generate_parser_expr(sep, is_lexical, true);
                    if is_lexical || self.ws_empty {
                        q
                    } else {
                        quote_spanned! {span=> ::winnow::combinator::preceded(|i: &mut #input_ty| ::winnow_grammar::rt::skip_trivia(#ws, i), #q) }
                    }
                }
                None => quote_spanned! {span=> ::winnow_grammar::rt::no_sep },
            };
            let max = match max {
                Some(m) => quote_spanned! {span=> ::core::option::Option::Some(#m) },
                None => quote_spanned! {span=> ::core::option::Option::None },
            };
            // Computed sides (ADR 26 D3) are evaluated where the
            // parser gets here; a `min` above the `max` fails.
            if let Some(c) = computed {
                let lo = match &c.min {
                    Some(e) => quote_spanned! {span=> #e },
                    None => quote_spanned! {span=> #min },
                };
                let hi = match &c.max {
                    Some(e) => quote_spanned! {span=> ::core::option::Option::Some(#e) },
                    None => {
                        quote_spanned! {span=> { let __m: ::core::option::Option<usize> = #max; __m } }
                    }
                };
                return quote_spanned! {span=>
                    (|i: &mut #input_ty| match ::winnow_grammar::rt::bounds(#lo, #hi) {
                        ::core::option::Option::Some((__lo, __hi)) => ::winnow::Parser::parse_next(
                            &mut #fold(__lo, #may_be_empty, __hi, #sep, #p, #init, #step),
                            i,
                        ),
                        ::core::option::Option::None => ::core::result::Result::Err(
                            ::winnow::error::ErrMode::Backtrack(<__WgEr as ::winnow::error::ParserError<_>>::from_input(i)),
                        ),
                    })
                };
            }
            return quote_spanned! {span=> #fold(#min, #may_be_empty, #max, #sep, #p, #init, #step) };
        }
        let fold = match (merge.is_some(), in_place) {
            (true, false) => {
                quote_spanned! {span=> ::winnow_grammar::rt::par_fold_recording }
            }
            (false, false) => quote_spanned! {span=> ::winnow_grammar::rt::fold_recording },
            (true, true) => {
                quote_spanned! {span=> ::winnow_grammar::rt::par_fold_in_place_recording }
            }
            (false, true) => {
                quote_spanned! {span=> ::winnow_grammar::rt::fold_in_place_recording }
            }
        };
        quote_spanned! {span=> #fold(0, #may_be_empty, #p, #init, #step) }
    }

    /// A sequence, with `discard` saying whether anyone will look at the
    /// values.
    ///
    /// `text(p)` and `dec(p)` keep only the span, so their elements are
    /// generated as discarded - which is what stops a `text(digit{1,2})` from
    /// collecting two `char`s into a `Vec` and then throwing it away. So is
    /// the sequence of a group nobody reads (an unbound one in `?`, `*`,
    /// `peek`, `not`, `until`, `count`, a `recover` synchronization point):
    /// a choice in it may then have alternatives of different shapes.
    pub fn generate_sequence_parser(
        &self,
        seq: &[ModelPattern],
        is_lexical: bool,
        discard: bool,
    ) -> TokenStream {
        let ws = self.ws();
        let input_ty = self.input_ty();
        let span = Span::mixed_site();
        let mut parsers = Vec::new();
        // The label each parser binds, where a guard after it reads it
        // (ADR 26 D4): such a sequence runs as statements, see `seq_bound`.
        let mut names: Vec<Option<syn::Ident>> = Vec::new();
        let bound = guard_reads_a_label(seq);
        let mut in_cut = false;

        let mut i = 0;
        while i < seq.len() {
            let p = &seq[i];
            // A run of fields is one scan (Nikaia #4532), where nobody reads
            // the values it would have yielded: one parser in the place of
            // the run's elements.
            if discard
                && !bound
                && let Some(n) = self.field_run(seq, i, is_lexical)
            {
                let input = &self.input_ident;
                let steps = self.field_run_steps(seq, i, n, in_cut);
                parsers.push(quote_spanned! {span=>
                    (|#input: &mut #input_ty| -> ::winnow::Result<(), ::winnow::error::ErrMode<__WgEr>> {
                        #steps
                        ::core::result::Result::Ok(())
                    })
                });
                i += 2 * n;
                continue;
            }
            if let ModelPattern::Cut(_) = p {
                in_cut = true;
                if i > 0 && !is_lexical && !self.ws_empty {
                    parsers.push(quote_spanned! {span=> (|i: &mut #input_ty| ::winnow_grammar::rt::skip_trivia(#ws, i)) });
                }
                let p_expr = self.generate_parser_expr(p, is_lexical, discard);
                if in_cut {
                    let cut = self.cut(span);
                    parsers.push(quote_spanned! {span=> #cut(#p_expr) });
                } else {
                    parsers.push(p_expr);
                }
                i += 1;
                continue;
            }

            // Infix WS - under the cut once it is passed
            if i > 0 && !is_lexical && !self.ws_empty {
                if in_cut {
                    parsers.push(
                        quote_spanned! {span=> (|i: &mut #input_ty| ::winnow_grammar::rt::skip_trivia_cut(#ws, i)) },
                    );
                } else {
                    parsers.push(
                        quote_spanned! {span=> (|i: &mut #input_ty| ::winnow_grammar::rt::skip_trivia(#ws, i)) },
                    );
                }
            }

            // A labelled element is read by a guard after it (ADR 26 D4),
            // even where nobody reads the sequence's value.
            let discard_p = discard && get_inner_binding(p).is_none();
            let p_expr = self.generate_parser_expr(p, is_lexical, discard_p);
            if in_cut {
                let cut = self.cut(span);
                parsers.push(quote_spanned! {span=> #cut(#p_expr) });
            } else {
                parsers.push(p_expr);
            }
            while names.len() < parsers.len() - 1 {
                names.push(None);
            }
            names.push(get_inner_binding(p).cloned());
            i += 1;
        }
        names.resize(parsers.len(), None);

        let parser = if parsers.len() == 1 {
            quote_spanned! {span=> #(#parsers)* }
        } else if bound {
            seq_bound(parsers, names, &input_ty)
        } else {
            seq_of(parsers, &input_ty)
        };
        if has_cut(seq) {
            if self.generic_ctx {
                quote_spanned! {span=> ::winnow_grammar::rt::cut_scope(#parser) }
            } else {
                quote_spanned! {span=> ::winnow_grammar::rt::recorded_cut_scope(#parser) }
            }
        } else {
            parser
        }
    }

    pub fn generate_delimited_expr(
        &self,
        inner: &[ModelPattern],
        open: &str,
        close: &str,
        is_lexical: bool,
        is_discarded: bool,
    ) -> TokenStream {
        let ws = self.ws();
        let input_ty = self.input_ty();
        let span = Span::mixed_site();
        let inner_parser = self.generate_sequence_parser(inner, is_lexical, is_discarded);

        let open_p = self.edge(self.delimiter(open), None);
        let close_p = self.edge(self.delimiter(close), None);

        // A cut inside holds up to the closing delimiter, as in
        // `generate_delimited_step`.
        let close = if is_lexical || self.ws_empty {
            close_p
        } else {
            quote_spanned! {span=> preceded(|i: &mut #input_ty| ::winnow_grammar::rt::skip_trivia(#ws, i), #close_p) }
        };
        let close = if has_cut(inner) {
            let cut = self.cut(span);
            quote_spanned! {span=> #cut(#close) }
        } else {
            close
        };

        if is_lexical || self.ws_empty {
            quote_spanned! {span=>
                delimited(#open_p, #inner_parser, #close)
            }
        } else {
            // Infix logic: Open, WS, Inner, WS, Close
            // This is: delimited(open, preceded(WS, inner), preceded(WS, close))
            quote_spanned! {span=>
                delimited(#open_p, preceded(|i: &mut #input_ty| ::winnow_grammar::rt::skip_trivia(#ws, i), #inner_parser), #close)
            }
        }
    }
}
