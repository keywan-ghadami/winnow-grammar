use super::Codegen;
use proc_macro2::{Span, TokenStream};
use quote::{format_ident, quote, quote_spanned};
use winnow_grammar_model::{
    analysis,
    model::{Rule, RuleVariant},
};

impl<'a> Codegen<'a> {
    pub fn generate_rule(&self, rule: &Rule) -> TokenStream {
        *self.current_rule.borrow_mut() = rule.name.to_string();
        let state_bound = self.state_bound();
        let ctx_param = self.ctx_param(&state_bound);
        if super::is_template(rule) {
            // Template rules are not compiled as functions of their own.
            // They are inlined directly at the call site in expr.rs via AST substitution.
            return quote! {};
        }

        let rule_name = &rule.name;
        let rule_name_str = rule_name.to_string();
        let is_ws_rule = rule_name_str == "WS";
        *self.current_boundary.borrow_mut() =
            self.frames.boundary_for(&rule_name_str).map(str::to_owned);
        let span = Span::mixed_site();
        let fn_name = format_ident!("parse_{}", rule_name, span = span);
        let input_ty = self.input_ty();
        let ret_type = &rule.return_type;
        let err_type = quote_spanned! { span=> ::winnow_grammar::ParseError };

        let mut params_tokens = Vec::new();
        let mut inner_params_tokens = Vec::new();
        let mut arg_names = Vec::new();

        // Only value parameters get here: a rule with a parser-typed or an
        // untyped parameter is a template (`is_template`) and is inlined at
        // its call sites instead of compiled to a function.
        for param in &rule.params {
            let name = &param.name;
            let ty = &param.ty;
            if let Some(t) = ty {
                params_tokens.push(quote! { mut #name: #t });
                inner_params_tokens.push(quote! { #name: #t });
                // Not spanned at the parameter: with the user's span, clippy
                // takes the call for the user's code and reports
                // `clone_on_copy` on every `isize` parameter.
                arg_names.push(quote! { ::core::clone::Clone::clone(&#name) });
            }
        }

        // **A `par_fold` rule skips nothing**, whatever its name says: not at
        // its start, not between its items. A piece begins at a frame, so
        // whitespace skipped there in one go would belong to a frame in
        // pieces, and the chunk count would change the result - the same
        // reason its entry point skips nothing (`entry_body`). Its body is the
        // fold and nothing else, so the rule is lexical in all but name.
        let is_lexical =
            rule.is_lexical || is_ws_rule || self.frames.par_folds.contains_key(&rule_name_str);
        let body = self.rule_body(rule, is_lexical);

        let vis = &rule.vis;
        let gen_params = &rule.generics.params;
        let where_preds = if let Some(w) = &rule.generics.where_clause {
            let p = &w.predicates;
            quote! { #p, }
        } else {
            quote! {}
        };

        let inner_fn = self.inner_fn(rule, is_lexical, &inner_params_tokens, &body, &where_preds);

        // The tracked copy of a grammar with a `#[stream]` rule is the inner
        // parser and what the stream readers are made of; the entry points
        // and the frame functions belong to the plain copy (ADR 27 §3).
        if self.edge_copy() {
            let stream_fns = self.generate_stream_fns(rule);
            return quote! {
                #inner_fn
                #stream_fns
            };
        }

        let (rule_lifetimes, rule_others) = split_generics(gen_params);
        let outer_generics = quote! {
            'a, #(#rule_lifetimes,)* #ctx_param #(, #rule_others)*
        };

        let outer_fn_body = self.entry_body(rule, &arg_names);

        // Outer function signature doesn't need to specify for<'a> if it already uses 'a in its signature
        // A doc comment on a rule belongs on the parser it generates; the
        // validator rejects every other attribute, so this is the whole set.
        let docs = rule
            .attrs
            .iter()
            .filter(|a| a.path().is_ident("doc"))
            .collect::<Vec<_>>();

        // **The `impl Parser` here must keep the `mixed_site` span.** The
        // parser it stands for holds the rule's parameters, and a parameter
        // of reference type (`names: &Names`) has a lifetime the opaque type
        // must capture. Edition 2024 captures every lifetime in scope, also
        // the elided ones; 2021 captures none it is not told to, and fails
        // with E0700. Which edition applies is the span's: `mixed_site` is
        // this crate's (2024), `call_site` would be the user's. A
        // `+ use<..>` cannot do it instead: it cannot name two elided
        // lifetimes (`a: &A, b: &B`). `tests/ref_param_test.rs` checks it.
        let outer_fn = quote_spanned! {span=>
            #(#docs)*
            #vis fn #fn_name<#outer_generics> (#(#params_tokens),*) -> impl ::winnow::Parser<
                #input_ty,
                #ret_type,
                #err_type
            >
            where
                #where_preds
            {
                #outer_fn_body
            }
        };

        let limited_fn = if super::has_depth(rule) {
            self.limited_entry(
                rule,
                &outer_generics,
                &params_tokens,
                &arg_names,
                &where_preds,
            )
        } else {
            quote! {}
        };

        let frame_fns = self.generate_frame_fns(rule);
        let stream_fns = if self.dual {
            quote! {}
        } else {
            self.generate_stream_fns(rule)
        };

        quote! {
            #inner_fn
            #outer_fn
            #limited_fn
            #frame_fns
            #stream_fns
        }
    }

    /// `parse_<rule>_depth`, the entry of a `#[depth]` rule with a limit: the
    /// passes of `parse_<rule>`, over the error types that count.
    fn limited_entry(
        &self,
        rule: &Rule,
        outer_generics: &TokenStream,
        params_tokens: &[TokenStream],
        arg_names: &[TokenStream],
        where_preds: &TokenStream,
    ) -> TokenStream {
        let span = Span::mixed_site();
        let (rule_name, vis, ret_type) = (&rule.name, &rule.vis, &rule.return_type);
        let input_ty = self.input_ty();
        let body = self.with_limit(|| self.entry_body(rule, arg_names));
        let limited_fn = format_ident!("parse_{}_depth", rule_name, span = span);
        let doc = format!(
            " [`parse_{rule_name}`] for an input that nests at most `depth` levels deep. A\n \
             rule that reaches itself is a level from where it is entered until it is\n \
             left, whichever rule of its cycle it is; one level more is an error where\n \
             it begins."
        );
        quote_spanned! {span=>
            #[doc = #doc]
            #[allow(dead_code)]
            #vis fn #limited_fn<#outer_generics> (depth: usize, #(#params_tokens),*) -> impl ::winnow::Parser<
                #input_ty,
                #ret_type,
                ::winnow_grammar::ParseError
            >
            where
                #where_preds
            {
                let __wg_depth = depth;
                #body
            }
        }
    }

    /// The body of a rule's parser: its variants as alternatives or, when
    /// some of them are left-recursive, the base variants followed by a loop
    /// that applies the recursive ones to the result so far.
    fn rule_body(&self, rule: &Rule, is_lexical: bool) -> TokenStream {
        let span = Span::mixed_site();
        let ret_type = &rule.return_type;
        let (recursive_refs, base_refs) =
            analysis::split_left_recursive(&rule.name, &rule.variants);

        if recursive_refs.is_empty() {
            // is_rule_start=true
            return self.generate_variants_body(
                &rule.variants,
                ret_type,
                is_lexical,
                true,
                rule.label.as_deref(),
            );
        }
        if base_refs.is_empty() {
            return quote_spanned! {span=>
                compile_error!("Left-recursive rule requires at least one non-recursive base variant.")
            };
        }
        let lhs_ident = format_ident!("lhs", span = span);
        let base_owned: Vec<RuleVariant> = base_refs.into_iter().cloned().collect();
        let recursive_owned: Vec<RuleVariant> = recursive_refs.into_iter().cloned().collect();

        let base_parser = self.generate_variants_body(
            &base_owned,
            ret_type,
            is_lexical,
            true,
            rule.label.as_deref(),
        );
        let loop_body =
            self.generate_recursive_loop_body(&recursive_owned, ret_type, &lhs_ident, is_lexical);

        quote_spanned! {span=>
            let mut #lhs_ident = #base_parser?;
            loop {
                #loop_body
                break;
            }
            ::core::result::Result::Ok(#lhs_ident)
        }
    }

    /// `parse_<rule>_inner`: the rule's body, generic over the error type,
    /// labelled with the rule's name and - while it runs - on the stack of
    /// rule names that recorded errors pick up.
    fn inner_fn(
        &self,
        rule: &Rule,
        is_lexical: bool,
        inner_params_tokens: &[TokenStream],
        body: &TokenStream,
        where_preds: &TokenStream,
    ) -> TokenStream {
        let rt_error = self.rt_error();
        let input_ty = self.input_ty();
        let state_bound = self.state_bound();
        let ctx_param = self.ctx_param(&state_bound);
        let ws_param = self.ctx_param(&quote! {});
        let input = &self.input_ident;
        let span = Span::mixed_site();
        let rule_name_str = rule.name.to_string();
        let inner_fn_name = self.inner_name(&rule_name_str, self.edge_copy());
        let ret_type = &rule.return_type;
        // The public parser reports `ParseError`; inside, the rule is generic
        // over its error type `__WgEr` (ADR 17): the entry point instantiates it
        // twice, once with `EmptyError` for the fast pass and once with
        // `ParseError` for the diagnosing one.
        let inner_err_type = quote_spanned! { span=> ::winnow::error::ErrMode<__WgEr> };

        let gen_params = &rule.generics.params;
        let (rule_lifetimes, rule_others) = split_generics(gen_params);
        let all_generics = quote! {
            'a, #(#rule_lifetimes,)* #ctx_param,
            __WgEr: #rt_error #(, #rule_others)*
        };

        let ws = self.ws();
        let ws_shadow = if rule_name_str == "WS" {
            quote_spanned! {span=>
                #[allow(dead_code)]
                fn #ws<'a, #ws_param, __WgEr>(_: &mut #input_ty) -> ::winnow::Result<(), ::winnow::error::ErrMode<__WgEr>> {
                    ::core::result::Result::Ok(())
                }
            }
        } else {
            quote! {}
        };

        let (enter, leave, fast_body) = self.count_levels(rule, is_lexical);

        quote_spanned! {span=>
            #[allow(dead_code)]
            fn #inner_fn_name<#all_generics>(#input: &mut #input_ty, #(#inner_params_tokens),*) -> ::winnow::Result<#ret_type, #inner_err_type>
            where
                #where_preds
            {
                use ::winnow::Parser;

                #ws_shadow

                #enter
                let mut body = |#input: &mut #input_ty| -> ::winnow::Result<#ret_type, #inner_err_type> {
                    use ::winnow::prelude::*;
                    #body
                };
                // The fast pass collects no label, so it calls the body
                // itself. Through `.context(Label)` LLVM merged the return
                // of a body that failed with the one that succeeded, and a
                // rule that did not apply wrote its whole result where the
                // error is three words (`examples/alt_profile.rs`, #52).
                #[cfg(not(feature = "trace"))]
                if !<__WgEr as ::winnow_grammar::Diagnostics>::RECORDING {
                    #fast_body
                }
                let mut parser = ::winnow::Parser::context(body, ::winnow::error::StrContext::Label(#rule_name_str));

                // The rule name sits on the live stack for the duration of the
                // body, so that an error RECORDED along the way picks it up.
                // Errors passed out collect it via `.context(Label)`. The fast
                // pass records nothing and keeps no stack.
                if <__WgEr as ::winnow_grammar::Diagnostics>::RECORDING {
                    ::winnow_grammar::Ctx::cx_mut(&mut #input.state).rules.push(#rule_name_str);
                }
                let result = {
                    #[cfg(feature = "trace")]
                    {
                        ::winnow::combinator::trace(#rule_name_str, parser).parse_next(#input)
                    }
                    #[cfg(not(feature = "trace"))]
                    {
                        parser.parse_next(#input)
                    }
                };
                if <__WgEr as ::winnow_grammar::Diagnostics>::RECORDING {
                    ::winnow_grammar::Ctx::cx_mut(&mut #input.state).rules.pop();
                }
                #leave
                result
            }
        }
    }

    /// What `inner_fn` does before the body and after it, and its call of the
    /// body in the fast pass. A rule that reaches itself counts its levels
    /// where the parse has a limit: a constant of the error type, so any other
    /// parse is compiled without.
    fn count_levels(
        &self,
        rule: &Rule,
        is_lexical: bool,
    ) -> (TokenStream, TokenStream, TokenStream) {
        let span = Span::mixed_site();
        let input = &self.input_ident;
        if !self.nesting_rules.contains(&rule.name.to_string()) {
            let fast_body = quote_spanned! {span=> return body(#input); };
            return (quote! {}, quote! {}, fast_body);
        }
        let (ws, input_ty) = (self.ws(), self.input_ty());
        // The skip before a syntactic rule's first token, for the place of an
        // error alone.
        let trivia = if is_lexical || self.ws_empty {
            quote_spanned! {span=> |_: &mut #input_ty| {} }
        } else {
            quote_spanned! {span=>
                |input: &mut #input_ty| {
                    let _: ::winnow::Result<(), ::winnow::error::ErrMode<__WgEr>> =
                        ::winnow_grammar::rt::skip_trivia(#ws, input);
                }
            }
        };
        let enter = quote_spanned! {span=>
            if <__WgEr as ::winnow_grammar::Diagnostics>::COUNTS {
                ::winnow_grammar::rt::depth::enter::<_, _, __WgEr>(#input, #trivia)?;
            }
        };
        let leave = quote_spanned! {span=>
            if <__WgEr as ::winnow_grammar::Diagnostics>::COUNTS {
                return ::winnow_grammar::rt::depth::leave(#input, result);
            }
        };
        // Two calls, so that the pass that does not count is the code it is
        // without `#[depth]`: a result named for both cost it two
        // instructions a rule.
        let fast_body = quote_spanned! {span=>
            if <__WgEr as ::winnow_grammar::Diagnostics>::COUNTS {
                let result = body(#input);
                return ::winnow_grammar::rt::depth::leave(#input, result);
            }
            return body(#input);
        };
        (enter, leave, fast_body)
    }

    /// The body of the public `parse_<rule>()`: the entry point running the
    /// inner parser in a fast pass and, if that fails, a diagnosing one.
    fn entry_body(&self, rule: &Rule, arg_names: &[TokenStream]) -> TokenStream {
        let input_ty = self.input_ty();
        let span = Span::mixed_site();
        let rule_name_str = rule.name.to_string();
        let inner_fn_name = format_ident!("parse_{}_inner", rule.name, span = span);
        let ret_type = &rule.return_type;
        let err_type = quote_spanned! { span=> ::winnow_grammar::ParseError };

        // The entry point tolerates whitespace around the input - except on a
        // `par_fold` rule. Its parser runs once per *piece* when the input is
        // parsed in pieces, and whitespace it skipped there would be skipped
        // at every piece start and end instead of once at the input's: a
        // frame beginning with a space would parse differently depending on
        // where the cut fell, and whitespace-only garbage between two frames
        // would be tolerated in the piece that happens to end there and
        // rejected in the sequential parse. Skipping nothing makes the two
        // agree on every input, which is the property `par_fold` promises.
        let is_par_fold = self.frames.par_folds.contains_key(&rule_name_str);
        let (ws_before, ws_after) = if is_par_fold || self.ws_empty {
            (quote! {}, quote! {})
        } else {
            (
                quote! { ::winnow_grammar::rt::skip_trivia(WS, input)?; },
                quote! { ::winnow_grammar::rt::skip_trivia(WS, input)?; },
            )
        };

        // The entry point runs the rule twice at most: a fast pass with
        // `EmptyError`, and - only if that fails - the diagnosing pass with
        // `ParseError`, whose error is the one reported (ADR 17). The typed
        // `let` names the error type of each pass; a turbofish could not,
        // because it would have to spell every generic of the rule.
        let fast_err =
            quote_spanned! {span=> ::winnow::error::ErrMode<::winnow::error::EmptyError> };
        let slow_err = quote_spanned! {span=> ::winnow::error::ErrMode<#err_type> };
        let limited = self.limited.get();
        let super::Passes {
            fast: fast_rule,
            slow: slow_rule,
            ..
        } = self.passes();
        let pass = |err: &TokenStream, rule_err: &TokenStream| {
            if limited {
                return quote! {
                    |input: &mut #input_ty| -> ::winnow::Result<#ret_type, #err> {
                        ::winnow_grammar::rt::depth::restart(input);
                        #ws_before
                        let result: ::winnow::Result<#ret_type, ::winnow::error::ErrMode<#rule_err>> =
                            #inner_fn_name(input, #(#arg_names),*);
                        let result = result.map_err(|e| e.map(|e| e.0))?;
                        #ws_after
                        ::core::result::Result::Ok(result)
                    }
                };
            }
            quote! {
                |input: &mut #input_ty| -> ::winnow::Result<#ret_type, #err> {
                    #ws_before
                    let result: ::winnow::Result<#ret_type, #err> = #inner_fn_name(input, #(#arg_names),*);
                    let result = result?;
                    #ws_after
                    ::core::result::Result::Ok(result)
                }
            }
        };
        let fast = pass(&fast_err, &fast_rule);
        let slow = pass(&slow_err, &slow_rule);
        // A `par_fold` rule replays from the item the fast pass stopped in.
        let entry = if is_par_fold {
            quote_spanned! {span=> ::winnow_grammar::rt::entry_framed }
        } else {
            quote_spanned! {span=> ::winnow_grammar::rt::entry }
        };

        // The lines an error made in the parse is placed by are this input's.
        let forget = if winnow_grammar_model::recover::makes_values(self.grammar) {
            quote! { ::winnow_grammar::rt::forget_place(input); }
        } else {
            quote! {}
        };
        let limit = if limited {
            let depth = format_ident!("__wg_depth", span = span);
            quote! {
                ::winnow_grammar::rt::depth::limit(
                    ::winnow_grammar::Ctx::cx_mut(&mut input.state),
                    #depth,
                );
            }
        } else {
            quote! {}
        };

        quote! {
            move |input: &mut #input_ty| -> ::winnow::Result<#ret_type, #err_type> {
                #forget
                #limit
                #entry(input, #fast, #slow)
            }
        }
    }

    /// The functions for parsing in pieces, next to the rule's parser:
    ///
    /// * on a `#[frame]` rule and on a `par_fold` rule,
    ///   `frames_<rule>(input, n)`: the byte ranges of `n` pieces, each
    ///   starting at a boundary (`rt::frames`);
    /// * on a `par_fold` rule, `merge_<rule>(a, b)`, the merge it was given,
    ///   and `parse_<rule>_pieces(input, new_context, how)`, the driver: it
    ///   cuts, parses every piece with `parse_<rule>()`, merges, and reports a
    ///   piece's error at its position in the whole input. `how` is a
    ///   `rt::Parallelism`: off, a number of pieces, or one per core; with
    ///   the `rayon` feature the pieces run in parallel, without it in
    ///   sequence - same cut, same answer.
    fn generate_frame_fns(&self, rule: &Rule) -> TokenStream {
        let rts = self.rts();
        // What the entry points take: `&str`, or `&[u8]` under `input bytes;`.
        let slice = if self.is_bytes() {
            quote! { [u8] }
        } else {
            quote! { str }
        };
        let span = Span::mixed_site();
        let rule_name_str = rule.name.to_string();
        let vis = &rule.vis;
        let frames_fn = format_ident!("frames_{}", rule.name, span = span);

        let boundary = if let Some(b) = self.frames.frames.get(&rule_name_str) {
            Some(b.clone())
        } else {
            self.frames
                .par_folds
                .get(&rule_name_str)
                .and_then(|item| self.frames.frames.get(item))
                .cloned()
        };
        let Some(boundary) = boundary else {
            return quote! {};
        };

        let frames = quote_spanned! {span=>
            /// The byte ranges of `n` pieces of `input`, each beginning at a
            /// frame boundary, together covering the input. Parse each piece
            /// with the rule's parser and combine the results.
            #[allow(dead_code)]
            #vis fn #frames_fn(input: &#slice, n: usize) -> ::std::vec::Vec<::core::ops::Range<usize>> {
                #rts::frames(input, #boundary, n)
            }
        };

        let merge = rule.variants.first().and_then(|v| match v.pattern.first() {
            Some(winnow_grammar_model::model::ModelPattern::Fold { merge: Some(m), .. }) => {
                Some(m.clone())
            }
            _ => None,
        });
        let driver = match merge {
            Some(m) => {
                let merge_fn = format_ident!("merge_{}", rule.name, span = span);
                let inner_fn = format_ident!("parse_{}_inner", rule.name, span = span);
                let ret_type = &rule.return_type;
                let pieces = self.generate_pieces_fns(rule, &boundary, &inner_fn, &merge_fn);
                let limited = if super::has_depth(rule) {
                    self.with_limit(|| {
                        self.generate_pieces_fns(rule, &boundary, &inner_fn, &merge_fn)
                    })
                } else {
                    quote! {}
                };
                quote_spanned! {span=>
                    /// The merge given to `par_fold`: combines the results of
                    /// two pieces.
                    #[allow(dead_code)]
                    #vis fn #merge_fn<'a>(a: #ret_type, b: #ret_type) -> #ret_type {
                        let mut merge = #m;
                        merge(a, b)
                    }

                    #pieces
                    #limited
                }
            }
            None => quote! {},
        };

        quote! {
            #frames
            #driver
        }
    }

    /// `parse_<rule>_pieces`, `parse_<rule>_pieces_with` and the readers of a
    /// `par_fold` rule.
    fn generate_pieces_fns(
        &self,
        rule: &Rule,
        boundary: &str,
        inner_fn: &proc_macro2::Ident,
        merge_fn: &proc_macro2::Ident,
    ) -> TokenStream {
        // A piece holds its own context, made by `new_context`.
        let input_ty = self.held_input_ty();
        let slice = if self.is_bytes() {
            quote! { [u8] }
        } else {
            quote! { str }
        };
        let state_bound = self.state_bound();
        let span = Span::mixed_site();
        let vis = &rule.vis;
        let pieces_fn = self.entry_name(format!("parse_{}_pieces", rule.name));
        let pieces_with_fn = self.entry_name(format!("parse_{}_pieces_with", rule.name));
        let ret_type = &rule.return_type;
        let super::Limit {
            limit_param,
            limit_arg,
            ..
        } = self.limit();
        let new_piece = self.new_piece();
        let (fast_pass, slow_pass) = self.piece_passes(inner_fn);
        let reader = if borrows_input(&quote! { #ret_type }) {
            // A block lives for one step; a result that borrows it
            // cannot outlive it (ADR 27 §1).
            quote! {}
        } else {
            self.generate_reader_fns(rule, boundary, inner_fn, merge_fn)
        };
        quote_spanned! {span=>
            #reader

            /// Parses `input` in pieces and merges: the cut is
            /// `frames_…`, the per-piece parser the rule's own (fast
            /// pass, then the diagnosing replay from the failing item -
            /// ADR 17), the merge `merge_…`. A piece's error is
            /// reported at its offset in `input`.
            ///
            /// Every piece parses with a clone of `context`, so the
            /// interner inside it is *shared* - symbols from two
            /// pieces mean the same thing, which is what ADR 14 asks
            /// for and what nothing used to do. A `user_state` that
            /// must start empty per piece instead of being copied
            /// wants `parse_…_pieces_with` - ADR 19.
            #[allow(dead_code)]
            #vis fn #pieces_fn<'a, __WgS: ::std::fmt::Debug + Clone #state_bound>(
                input: &'a #slice,
                context: &::winnow_grammar::ParseContext<__WgS>,
                #limit_param
                how: ::winnow_grammar::rt::Parallelism,
            ) -> ::core::result::Result<#ret_type, ::winnow_grammar::ParseError>
            where
                __WgS: ::std::fmt::Debug + Clone + Sync,
                #ret_type: Send,
            {
                #pieces_with_fn(input, || context.clone(), #limit_arg how)
            }

            /// [`#pieces_fn`] with a context *built* per piece rather
            /// than cloned: for a `user_state` that has to start empty
            /// in every piece - a table whose slots are the piece's
            /// own, an accumulator that must not be copied.
            ///
            /// The closure is where an interner is shared, by cloning
            /// one into each context; a closure that builds a fresh
            /// interner gives every piece its own numbering, and
            /// symbols from two pieces are then not comparable.
            #[allow(dead_code)]
            #vis fn #pieces_with_fn<'a, __WgS: ::std::fmt::Debug + Clone #state_bound>(
                input: &'a #slice,
                new_context: impl Fn() -> ::winnow_grammar::ParseContext<__WgS> + Sync,
                #limit_param
                how: ::winnow_grammar::rt::Parallelism,
            ) -> ::core::result::Result<#ret_type, ::winnow_grammar::ParseError>
            where
                __WgS: ::std::fmt::Debug + Clone,
                #ret_type: Send,
            {
                ::winnow_grammar::rt::fold_pieces(
                    input,
                    #boundary,
                    how,
                    #new_piece,
                    |piece: &mut #input_ty| -> ::winnow::Result<#ret_type, ::winnow::error::ErrMode<::winnow::error::EmptyError>> {
                        #fast_pass
                    },
                    |piece: &mut #input_ty| -> ::winnow::Result<#ret_type, ::winnow::error::ErrMode<::winnow_grammar::ParseError>> {
                        #slow_pass
                    },
                    #merge_fn,
                )
            }
        }
    }

    /// What makes a piece's context from `new_context`: with a limit, one that
    /// has it.
    fn new_piece(&self) -> TokenStream {
        if !self.limited.get() {
            return quote_spanned! {Span::mixed_site()=> new_context };
        }
        quote_spanned! {Span::mixed_site()=>
            || {
                let mut context = new_context();
                ::winnow_grammar::rt::depth::limit(&mut context, __wg_depth);
                context
            }
        }
    }

    /// The bodies of a piece's fast and diagnosing pass over `piece`.
    fn piece_passes(&self, inner_fn: &proc_macro2::Ident) -> (TokenStream, TokenStream) {
        if !self.limited.get() {
            let plain = quote_spanned! {Span::mixed_site()=> #inner_fn(piece) };
            return (plain.clone(), plain);
        }
        let super::Passes { fast, slow, .. } = self.passes();
        let of = |e: TokenStream| {
            quote_spanned! {Span::mixed_site()=>
                ::winnow_grammar::rt::depth::restart(piece);
                let result: ::winnow::Result<_, ::winnow::error::ErrMode<#e>> = #inner_fn(piece);
                result.map_err(|e| e.map(|e| e.0))
            }
        };
        (of(fast), of(slow))
    }

    /// `parse_<rule>_reader` and `parse_<rule>_reader_with` on a `par_fold`
    /// rule: its input read from a `std::io::Read` in blocks, each cut at
    /// the last boundary in it and parsed with `parse_<rule>_pieces_with`
    /// (ADR 27 §1). A text grammar's block is checked as UTF-8 first.
    fn generate_reader_fns(
        &self,
        rule: &Rule,
        boundary: &str,
        inner_fn: &proc_macro2::Ident,
        merge_fn: &proc_macro2::Ident,
    ) -> TokenStream {
        let span = Span::mixed_site();
        // The input of a block, whose lifetime is the block's: the result
        // does not borrow it.
        let input_ty_elided = if self.is_bytes() {
            quote! { ::winnow_grammar::ParseBytes<'_, __WgS> }
        } else {
            quote! { ::winnow_grammar::ParseInput<'_, __WgS> }
        };
        let state_bound = self.state_bound();
        let vis = &rule.vis;
        let ret_type = &rule.return_type;
        let reader_fn = self.entry_name(format!("parse_{}_reader", rule.name));
        let reader_with_fn = self.entry_name(format!("parse_{}_reader_with", rule.name));
        let super::Limit {
            limit_param,
            limit_arg,
            ..
        } = self.limit();
        let new_piece = self.new_piece();
        let (fast_pass, slow_pass) = self.piece_passes(inner_fn);
        let view = if self.is_bytes() {
            quote! {}
        } else {
            quote_spanned! {span=> let block = ::winnow_grammar::rt::text_block(block)?; }
        };
        quote_spanned! {span=>
            /// Parses what `reader` yields, in blocks of `reading.block`
            /// bytes: each block is cut just past the last frame boundary in
            /// it and parsed as `parse_…_pieces` parses its input, with
            /// `how`; the rest waits for the next block. The results are
            /// merged in order, so the answer is the parse of the whole input
            /// in memory, in a buffer of at most `reading.max_frame` plus one
            /// block. An error is at its offset in the stream - ADR 27.
            #[allow(dead_code)]
            #vis fn #reader_fn<__WgS: ::std::fmt::Debug + Clone #state_bound>(
                reader: impl ::std::io::Read,
                context: &::winnow_grammar::ParseContext<__WgS>,
                #limit_param
                how: ::winnow_grammar::rt::Parallelism,
                reading: ::winnow_grammar::rt::Reading,
            ) -> ::core::result::Result<#ret_type, ::winnow_grammar::ParseError>
            where
                __WgS: ::std::fmt::Debug + Clone + Sync,
                #ret_type: Send,
            {
                #reader_with_fn(reader, || context.clone(), #limit_arg how, reading)
            }

            /// [`#reader_fn`] with a context *built* per piece rather than
            /// cloned - see `parse_…_pieces_with`.
            #[allow(dead_code)]
            #vis fn #reader_with_fn<__WgS: ::std::fmt::Debug + Clone #state_bound>(
                reader: impl ::std::io::Read,
                new_context: impl Fn() -> ::winnow_grammar::ParseContext<__WgS> + Sync,
                #limit_param
                how: ::winnow_grammar::rt::Parallelism,
                reading: ::winnow_grammar::rt::Reading,
            ) -> ::core::result::Result<#ret_type, ::winnow_grammar::ParseError>
            where
                __WgS: ::std::fmt::Debug + Clone,
                #ret_type: Send,
            {
                // What an error's position says is the context's: one is
                // built to ask it, once a stream.
                let positions = new_context().positions;
                ::winnow_grammar::rt::fold_reader_as(
                    reader,
                    #boundary,
                    reading,
                    positions,
                    |block: &[u8]| {
                        #view
                        ::winnow_grammar::rt::fold_pieces_counted(
                            block,
                            #boundary,
                            how,
                            &#new_piece,
                            |piece: &mut #input_ty_elided| -> ::winnow::Result<#ret_type, ::winnow::error::ErrMode<::winnow::error::EmptyError>> {
                                #fast_pass
                            },
                            |piece: &mut #input_ty_elided| -> ::winnow::Result<#ret_type, ::winnow::error::ErrMode<::winnow_grammar::ParseError>> {
                                #slow_pass
                            },
                            #merge_fn,
                        )
                    },
                    |a, b| #merge_fn(a, b),
                )
            }
        }
    }
}

/// A rule's generic parameters split into its lifetimes and the rest (types
/// and consts). The generated functions put their own type parameters
/// (`__WgS`, `__WgEr`) in front of the rule's, and Rust wants every lifetime
/// before the first type parameter, so the rule's lifetimes go right after
/// `'a` and its other parameters after the generated ones.
fn split_generics(
    params: &syn::punctuated::Punctuated<syn::GenericParam, syn::Token![,]>,
) -> (Vec<&syn::GenericParam>, Vec<&syn::GenericParam>) {
    params
        .iter()
        .partition(|g| matches!(g, syn::GenericParam::Lifetime(_)))
}

/// Does the type name a lifetime other than `'static` - in a rule's return
/// type, the input's `'a`?
fn borrows_input(ty: &TokenStream) -> bool {
    use proc_macro2::TokenTree;
    let mut tokens = ty.clone().into_iter().peekable();
    while let Some(t) = tokens.next() {
        match t {
            TokenTree::Punct(p) if p.as_char() == '\'' => {
                if let Some(TokenTree::Ident(id)) = tokens.peek()
                    && id != "static"
                {
                    return true;
                }
            }
            TokenTree::Group(g) if borrows_input(&g.stream()) => return true,
            _ => {}
        }
    }
    false
}
