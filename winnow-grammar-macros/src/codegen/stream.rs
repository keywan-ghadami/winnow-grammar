//! `parse_<rule>_reader` for a `#[stream]` rule (ADR 27 §3).
//!
//! The path from the stream rule to its fold is cut into steps, each a
//! function generic over the input's lifetime and the error type like every
//! rule's: a **prefix** per rule (its elements before the call the path
//! continues in, returning what crosses and the arguments of that call), an
//! **item** (one element of the fold), and a **suffix** per rule (its
//! elements after, returning what its action needs). The reader function
//! runs them through `rt::stream::Stream` in order, the fold's loop and every
//! action of the path in between, where no view into the input is alive.

use super::{Codegen, Limit, Passes, has_depth};
use proc_macro2::{Span, TokenStream};
use quote::{format_ident, quote, quote_spanned};
use winnow_grammar_model::model::{ModelPattern, Rule};
use winnow_grammar_model::parser::FoldBounds;
use winnow_grammar_model::stream::{Level, StreamPath};

impl Codegen<'_> {
    /// The body of a stream's end step: the trivia after the last item, or
    /// nothing where the grammar's `WS` is empty (`ws_empty`).
    fn end_skip(&self, ws: &syn::Ident) -> TokenStream {
        let span = Span::mixed_site();
        if self.ws_empty {
            quote_spanned! {span=> let _ = input; ::core::result::Result::Ok(()) }
        } else {
            quote_spanned! {span=> ::winnow_grammar::rt::skip_trivia(#ws, input) }
        }
    }

    /// The function of the stream's end step, over `ws` (`end_skip`).
    fn end_step(&self, path: &StreamPath, end_fn: &syn::Ident, ws: &syn::Ident) -> TokenStream {
        let span = Span::mixed_site();
        let (input_ty, rt_error, state_bound) =
            (self.input_ty(), self.rt_error(), self.state_bound());
        let emits_bound = self.path_emits_bound(path);
        let end_body = self.end_skip(ws);
        quote_spanned! {span=>
            #[allow(dead_code, non_snake_case)]
            fn #end_fn<'a, __WgC: ::winnow_grammar::Ctx<State: ::std::fmt::Debug + Clone #state_bound> #emits_bound, __WgEr: #rt_error>(
                input: &mut #input_ty,
            ) -> ::winnow::Result<(), ::winnow::error::ErrMode<__WgEr>> {
                #end_body
            }
        }
    }

    /// The entries of a `#[stream]` rule, and for a `#[depth]` rule the same
    /// again with a limit.
    pub fn generate_stream_fns(&self, rule: &Rule) -> TokenStream {
        let plain = self.stream_fns(rule);
        if !has_depth(rule) {
            return plain;
        }
        let limited = self.with_limit(|| self.stream_fns(rule));
        quote! { #plain #limited }
    }

    fn stream_fns(&self, rule: &Rule) -> TokenStream {
        let ws = self.ws();
        let name = rule.name.to_string();
        let Some(path) = self.streams.paths.get(&name) else {
            return quote! {};
        };
        let span = Span::mixed_site();
        let Limit {
            limit, limit_param, ..
        } = self.limit();
        let state_bound = self.state_bound();
        let vis = &rule.vis;
        let (kind, view) = (self.stream_kind(), self.stream_view());
        let (k, reach, plain_buf) = (self.edge_k, self.reach, self.plain_buffer());
        let reader_fn = self.entry_name(format!("parse_{}_reader", rule.name));
        let ret = &rule.return_type;
        let params: Vec<TokenStream> = rule
            .params
            .iter()
            .map(|p| {
                let (n, t) = (&p.name, p.ty.as_ref());
                let t = t.expect("a stream rule's parameters are values");
                quote! { #n: #t }
            })
            .collect();
        let names: Vec<&syn::Ident> = rule.params.iter().map(|p| &p.name).collect();
        let end_fn = self.step_name(format!("__stream_{}_end", rule.name));
        let mut helpers = self.end_step(path, &end_fn, &ws);
        // The reader's body: a prefix, a suffix and the end call their plain
        // copy under `Pass::last`, the fold's item does not (`plain_items`).
        let body = self.with_plain_calls(false, || {
            self.stream_level(path, 0, &view, &mut helpers, false)
        });
        // The slice entry's body: the same steps, calling the plain step
        // functions once the input is all there. The reader's body does not
        // call them, so that a program with the reader and the parse in
        // memory but no slice entry does not instantiate them: a plain rule
        // with a second caller is no longer taken into the fold in memory
        // (cut_profile `stmts_*`, one call per item).
        let slice_body = self.with_plain_calls(true, || {
            self.stream_level(path, 0, &view, &mut TokenStream::new(), false)
        });
        if self.dual {
            // The same steps again from the plain rules, for an input that is
            // all there (`step_call`); their calls are already in `body`.
            self.plain_steps.set(true);
            self.streaming.set(false);
            let plain_end = self.step_name(format!("__stream_{}_end", rule.name));
            helpers.extend(self.end_step(path, &plain_end, &self.ws()));
            let _ = self.stream_level(path, 0, &view, &mut helpers, false);
            self.streaming.set(true);
            self.plain_steps.set(false);
        }
        let finish = |plain: bool, send: bool| {
            let call = step_call(
                &view,
                &end_fn,
                &[],
                plain,
                (false, false, false),
                &self.passes(),
            );
            let keep = step_keep(&kind, &view, &end_fn, &[], send, &self.passes());
            quote! { #call, #keep }
        };
        let async_finish = path.asynch.then(|| finish(self.dual, true));
        let (finish, slice_finish) = (finish(self.dual, false), finish(self.dual, false));
        let slice_entry = self.stream_slice_fn(rule, &slice_body, &slice_finish, (&params, &names));
        let each_fn = if path.each {
            self.stream_each_fn(
                rule,
                path,
                &view,
                &kind,
                (&finish, &slice_finish),
                (&params, &names),
            )
        } else {
            quote! {}
        };
        let async_fns = match &async_finish {
            Some(f) => self.stream_async_fns(rule, path, (&view, &kind), f, &params),
            None => quote! {},
        };
        // The entries with a limit are more callers of the same steps.
        let helpers = if self.limited.get() {
            quote! {}
        } else {
            helpers
        };
        quote_spanned! {span=>
            #helpers
            #each_fn

            /// Parses what `reader` yields, one item of the rule's `fold` at
            /// a time, in a buffer of at most `reading.max_frame` bytes past
            /// the start of each item, plus a block (ADR 27 §3). The answer
            /// is the parse of the whole input in memory; errors are at their
            /// offset in the stream. `context` is the parse's: its user state
            /// and its recoveries are there when the call returns.
            #[allow(dead_code, non_snake_case, unused_mut, unused_variables, clippy::let_unit_value)]
            #vis fn #reader_fn<__WgS: ::std::fmt::Debug + Clone #state_bound>(
                reader: impl ::std::io::Read,
                context: &mut ::winnow_grammar::ParseContext<__WgS>,
                #limit_param
                reading: ::winnow_grammar::rt::Reading,
                #(#params),*
            ) -> ::core::result::Result<#ret, ::winnow_grammar::ParseError> {
                #limit
                let mut __stream = ::winnow_grammar::rt::stream::Stream::<#kind, _, __WgS, #reach #plain_buf>::new(
                    reader, context, reading, #k,
                );
                let __value = #body;
                __stream.finish(#finish)?;
                ::core::result::Result::Ok(__value)
            }

            #slice_entry

            #async_fns
        }
    }

    /// `#[stream(async)]`: `parse_<rule>_reader_async`, and
    /// `parse_<rule>_reader_each_async` where the rule has `_each` entries: the reader functions over an
    /// [`AsyncRefill`](::winnow_grammar::rt::AsyncRefill), for a task. Their
    /// stream is `Deferred`: a step that needs bytes it does not have stops
    /// and is called again after the read is awaited (`awaited`), so that
    /// only the read is awaited (Nikaia issue 3431). The blocking reader's
    /// body is another copy, which knows nothing of this.
    fn stream_async_fns(
        &self,
        rule: &Rule,
        path: &StreamPath,
        (view, kind): (&TokenStream, &TokenStream),
        finish: &TokenStream,
        params: &[TokenStream],
    ) -> TokenStream {
        let span = Span::mixed_site();
        let Limit {
            limit, limit_param, ..
        } = self.limit();
        let state_bound = self.state_bound();
        let vis = &rule.vis;
        let ret = &rule.return_type;
        let (k, reach) = (self.edge_k, self.reach);
        let plain_buf = self.plain_buffer();
        let async_fn = self.entry_name(format!("parse_{}_reader_async", rule.name));
        let reader_doc = format!(
            " [`parse_{}_reader`], reading from `source` in a task: only its reads are\n              awaited, the steps between two of them parse what has arrived. The answer\n              and the errors are those of the blocking reader.",
            rule.name
        );
        self.async_body.set(true);
        let body = self.with_plain_calls(false, || {
            self.stream_level(path, 0, view, &mut TokenStream::new(), false)
        });
        self.async_body.set(false);
        let end = awaited(true, quote_spanned! {span=> __stream.chunk(&[], #finish) });
        let at_end = awaited(true, quote_spanned! {span=> __stream.end_of_input() });
        let each = if path.each {
            let each_fn = self.entry_name(format!("parse_{}_reader_each_async", rule.name));
            let each_doc = format!(
                " [`parse_{}_reader_each`], reading from `source` in a task, as\n              [`parse_{}_reader_async`] does.",
                rule.name, rule.name
            );
            let (buf_ty, _) = self.each_buffer(path);
            self.each_body.set(true);
            self.async_body.set(true);
            let body = self.with_plain_calls(false, || {
                self.stream_level(path, 0, view, &mut TokenStream::new(), true)
            });
            self.async_body.set(false);
            self.each_body.set(false);
            self.shelf_body.set(false);
            let spare_async = spare_for(&body);
            let item = self.stream_item_type(path);
            quote_spanned! {span=>
                #[doc = #each_doc]
                #[allow(dead_code, non_snake_case, unused_mut, unused_variables, clippy::let_unit_value)]
                #vis async fn #each_fn<__WgS: ::std::fmt::Debug + Clone #state_bound, __WgB>(
                    mut source: impl ::winnow_grammar::rt::AsyncRefill,
                    context: &mut ::winnow_grammar::ParseContext<__WgS>,
                    #limit_param
                    reading: ::winnow_grammar::rt::Reading,
                    #(#params,)*
                    mut each: impl for<'a> FnMut(&#item) -> ::core::ops::ControlFlow<__WgB>,
                ) -> ::core::result::Result<::core::ops::ControlFlow<__WgB, #ret>, ::winnow_grammar::ParseError> {
                    let mut __broken: ::core::option::Option<__WgB> = ::core::option::Option::None;
                    let __again = false;
                    let mut __wg_spare = #spare_async;
                    #limit
                    let mut __stream = ::winnow_grammar::rt::stream::Stream::<#kind, ::winnow_grammar::rt::stream::Deferred, __WgS, #reach #buf_ty>::new(
                        ::core::default::Default::default(), context, reading, #k,
                    );
                    __stream.context().emitting = true;
                    let __value = #body;
                    #end?;
                    #at_end?;
                    ::core::result::Result::Ok(::core::ops::ControlFlow::Continue(__value))
                }
            }
        } else {
            quote! {}
        };
        quote_spanned! {span=>
            #[doc = #reader_doc]
            #[allow(dead_code, non_snake_case, unused_mut, unused_variables, clippy::let_unit_value)]
            #vis async fn #async_fn<__WgS: ::std::fmt::Debug + Clone #state_bound>(
                mut source: impl ::winnow_grammar::rt::AsyncRefill,
                context: &mut ::winnow_grammar::ParseContext<__WgS>,
                #limit_param
                reading: ::winnow_grammar::rt::Reading,
                #(#params),*
            ) -> ::core::result::Result<#ret, ::winnow_grammar::ParseError> {
                #limit
                let mut __stream = ::winnow_grammar::rt::stream::Stream::<#kind, ::winnow_grammar::rt::stream::Deferred, __WgS, #reach #plain_buf>::new(
                    ::core::default::Default::default(), context, reading, #k,
                );
                let __value = #body;
                #end?;
                #at_end?;
                ::core::result::Result::Ok(__value)
            }

            #each
        }
    }

    /// `parse_<rule>_slice`: the stream rule over an input all in memory,
    /// its passes those of the parse in memory (`rt::stream::slice_passes`);
    /// and in a text grammar `parse_<rule>_str`, the same over a `&str`,
    /// which is not checked as UTF-8 again. Both call one function, which
    /// takes whether the input is checked.
    fn stream_slice_fn(
        &self,
        rule: &Rule,
        slice_body: &TokenStream,
        slice_finish: &TokenStream,
        (params, names): (&[TokenStream], &[&syn::Ident]),
    ) -> TokenStream {
        let span = Span::mixed_site();
        let Limit {
            limit,
            limit_param,
            limit_arg,
        } = self.limit();
        let plain_whole = self.plain_whole();
        let state_bound = self.state_bound();
        let vis = &rule.vis;
        let ret = &rule.return_type;
        let kind = self.stream_kind();
        let (k, reach) = (self.edge_k, self.reach);
        let slice_fn = self.entry_name(format!("parse_{}_slice", rule.name));
        let whole_fn = self.entry_name(format!("__wg_{}_whole", rule.name));
        let doc = slice_doc(&format!("parse_{}_reader", rule.name));
        let str_entry = self.str_entry(
            rule,
            &whole_fn,
            &quote! { ::core::result::Result<#ret, ::winnow_grammar::ParseError> },
            (params, names),
            &[],
        );
        quote_spanned! {span=>
            #[allow(dead_code, non_snake_case, unused_mut, unused_variables, clippy::let_unit_value)]
            fn #whole_fn<__WgS: ::std::fmt::Debug + Clone #state_bound>(
                input: &[u8],
                checked: bool,
                context: &mut ::winnow_grammar::ParseContext<__WgS>,
                #limit_param
                #(#params),*
            ) -> ::core::result::Result<#ret, ::winnow_grammar::ParseError> {
                let mut __run = |context: &mut ::winnow_grammar::ParseContext<__WgS>, #(#params),*|
                    -> ::core::result::Result<#ret, ::winnow_grammar::ParseError>
                {
                    #limit
                    let mut __stream = ::winnow_grammar::rt::stream::Stream::<#kind, _, __WgS, #reach, true #plain_whole>::whole(
                        input, checked, context, #k,
                    );
                    let __value = #slice_body;
                    __stream.finish(#slice_finish)?;
                    ::core::result::Result::Ok(__value)
                };
                ::winnow_grammar::rt::stream::slice_passes(context, |context, _| {
                    __run(context, #(::core::clone::Clone::clone(&#names)),*)
                })
            }

            #[doc = #doc]
            #[allow(dead_code, non_snake_case, clippy::let_unit_value)]
            #vis fn #slice_fn<__WgS: ::std::fmt::Debug + Clone #state_bound>(
                input: &[u8],
                context: &mut ::winnow_grammar::ParseContext<__WgS>,
                #limit_param
                #(#params),*
            ) -> ::core::result::Result<#ret, ::winnow_grammar::ParseError> {
                #whole_fn(input, false, context, #limit_arg #(#names),*)
            }

            #str_entry
        }
    }

    /// `parse_<rule>_str` / `parse_<rule>_str_each` in a text grammar: the
    /// slice entry over a `&str`, whose bytes the stream does not check as
    /// UTF-8 again. Nothing in a byte grammar.
    fn str_entry(
        &self,
        rule: &Rule,
        whole_fn: &syn::Ident,
        ret: &TokenStream,
        (params, names): (&[TokenStream], &[&syn::Ident]),
        each: &[TokenStream],
    ) -> TokenStream {
        if self.is_bytes() {
            return quote! {};
        }
        let span = Span::mixed_site();
        let Limit {
            limit_param,
            limit_arg,
            ..
        } = self.limit();
        let state_bound = self.state_bound();
        let vis = &rule.vis;
        let (str_fn, slice_fn, generics) = if each.is_empty() {
            (
                self.entry_name(format!("parse_{}_str", rule.name)),
                format!("parse_{}_slice", rule.name),
                quote! {},
            )
        } else {
            (
                self.entry_name(format!("parse_{}_str_each", rule.name)),
                format!("parse_{}_slice_each", rule.name),
                quote! { , __WgB },
            )
        };
        let doc = format!(
            " [`{slice_fn}`] over a `&str`: the same parse, without checking the input as\n \
             UTF-8 again."
        );
        let each_arg = if each.is_empty() {
            quote! {}
        } else {
            quote! { each }
        };
        quote_spanned! {span=>
            #[doc = #doc]
            #[allow(dead_code, non_snake_case, clippy::let_unit_value)]
            #vis fn #str_fn<__WgS: ::std::fmt::Debug + Clone #state_bound #generics>(
                input: &str,
                context: &mut ::winnow_grammar::ParseContext<__WgS>,
                #limit_param
                #(#params,)*
                #(#each)*
            ) -> #ret {
                #whole_fn(input.as_bytes(), true, context, #limit_arg #(#names,)* #each_arg)
            }
        }
    }

    /// The bodies of the `_each` entries: the reader's, that of an input all in
    /// memory, and the one whose items come with a hold on their buffer.
    fn each_bodies(&self, path: &StreamPath, view: &TokenStream) -> [TokenStream; 3] {
        self.each_body.set(true);
        let body = self.with_plain_calls(false, || {
            self.stream_level(path, 0, view, &mut TokenStream::new(), true)
        });
        let slice_body = self.with_plain_calls(true, || {
            self.stream_level(path, 0, view, &mut TokenStream::new(), true)
        });
        self.held_body.set(true);
        let held_body = self.with_plain_calls(false, || {
            self.stream_level(path, 0, view, &mut TokenStream::new(), true)
        });
        self.held_body.set(false);
        self.each_body.set(false);
        self.shelf_body.set(false);
        [body, slice_body, held_body]
    }

    /// `parse_<rule>_reader_each` of a stream rule whose fold has `each`:
    /// the reader function, showing every item to a callback.
    fn stream_each_fn(
        &self,
        rule: &Rule,
        path: &StreamPath,
        view: &TokenStream,
        kind: &TokenStream,
        (finish, slice_finish): (&TokenStream, &TokenStream),
        (params, names): (&[TokenStream], &[&syn::Ident]),
    ) -> TokenStream {
        let span = Span::mixed_site();
        let Limit {
            limit,
            limit_param,
            limit_arg,
        } = self.limit();
        let state_bound = self.state_bound();
        let vis = &rule.vis;
        let ret = &rule.return_type;
        let k = self.edge_k;
        let reach = self.reach;
        let each_fn = self.entry_name(format!("parse_{}_reader_each", rule.name));
        let slice_each_fn = self.entry_name(format!("parse_{}_slice_each", rule.name));
        let slice_doc = slice_doc(&format!("parse_{}_reader_each", rule.name));
        let (buf_ty, whole_ty) = self.each_buffer(path);
        let [body, slice_body, held_body] = self.each_bodies(path, view);
        let item = self.stream_item_type(path);
        let held = self.stream_held_fn(rule, path, &held_body, finish, params);
        let whole_each_fn = self.entry_name(format!("__wg_{}_whole_each", rule.name));
        let str_each = self.str_entry(
            rule,
            &whole_each_fn,
            &quote! { ::core::result::Result<::core::ops::ControlFlow<__WgB, #ret>, ::winnow_grammar::ParseError> },
            (params, names),
            &[quote! { mut each: impl for<'a> FnMut(&#item) -> ::core::ops::ControlFlow<__WgB>, }],
        );
        let spare = spare_for(&body);
        let spare_slice = spare_for(&slice_body);
        quote_spanned! {span=>
            /// [`#reader_fn`], showing `each` every item of the fold as
            /// it is taken, before the fold's step takes it. `each`
            /// returning `Break(b)` ends the parse there - nothing after
            /// that item is read - with `Ok(Break(b))`; a parse that
            /// reads to the end is `Ok(Continue(value))`. Items are seen
            /// once each, in order; the grammar's fold runs as it always
            /// does (ADR 27 §3).
            #[allow(dead_code, non_snake_case, unused_mut, unused_variables, clippy::let_unit_value)]
            #vis fn #each_fn<__WgS: ::std::fmt::Debug + Clone #state_bound, __WgB>(
                reader: impl ::std::io::Read,
                context: &mut ::winnow_grammar::ParseContext<__WgS>,
                #limit_param
                reading: ::winnow_grammar::rt::Reading,
                #(#params,)*
                mut each: impl for<'a> FnMut(&#item) -> ::core::ops::ControlFlow<__WgB>,
            ) -> ::core::result::Result<::core::ops::ControlFlow<__WgB, #ret>, ::winnow_grammar::ParseError> {
                let mut __broken: ::core::option::Option<__WgB> = ::core::option::Option::None;
                let __again = false;
                // The room of the steps' sinks, from one attempt to the next.
                let mut __wg_spare = #spare;
                #limit
                let mut __stream = ::winnow_grammar::rt::stream::Stream::<#kind, _, __WgS, #reach #buf_ty>::new(
                    reader, context, reading, #k,
                );
                // An emit reaches `each` through `_state` from here on, never
                // through the context itself; dropping `__stream` clears it
                // again (ADR 28).
                __stream.context().emitting = true;
                let __value = #body;
                __stream.finish(#finish)?;
                ::core::result::Result::Ok(::core::ops::ControlFlow::Continue(__value))
            }

            #[allow(dead_code, non_snake_case, unused_mut, unused_variables, clippy::let_unit_value)]
            fn #whole_each_fn<__WgS: ::std::fmt::Debug + Clone #state_bound, __WgB>(
                input: &[u8],
                checked: bool,
                context: &mut ::winnow_grammar::ParseContext<__WgS>,
                #limit_param
                #(#params,)*
                mut each: impl for<'a> FnMut(&#item) -> ::core::ops::ControlFlow<__WgB>,
            ) -> ::core::result::Result<::core::ops::ControlFlow<__WgB, #ret>, ::winnow_grammar::ParseError> {
                let mut __run = |context: &mut ::winnow_grammar::ParseContext<__WgS>, __again: bool, #(#params),*|
                    -> ::core::result::Result<::core::ops::ControlFlow<__WgB, #ret>, ::winnow_grammar::ParseError>
                {
                    let mut __broken: ::core::option::Option<__WgB> = ::core::option::Option::None;
                    let mut __wg_spare = #spare_slice;
                    #limit
                    let mut __stream = ::winnow_grammar::rt::stream::Stream::<#kind, _, __WgS, #reach, true #whole_ty>::whole(
                        input, checked, context, #k,
                    );
                    __stream.context().emitting = true;
                    let __value = #slice_body;
                    __stream.finish(#slice_finish)?;
                    ::core::result::Result::Ok(::core::ops::ControlFlow::Continue(__value))
                };
                ::winnow_grammar::rt::stream::slice_passes(context, |context, __again| {
                    __run(context, __again, #(::core::clone::Clone::clone(&#names)),*)
                })
            }

            #held

            #[doc = #slice_doc]
            #[allow(dead_code, non_snake_case, clippy::let_unit_value)]
            #vis fn #slice_each_fn<__WgS: ::std::fmt::Debug + Clone #state_bound, __WgB>(
                input: &[u8],
                context: &mut ::winnow_grammar::ParseContext<__WgS>,
                #limit_param
                #(#params,)*
                mut each: impl for<'a> FnMut(&#item) -> ::core::ops::ControlFlow<__WgB>,
            ) -> ::core::result::Result<::core::ops::ControlFlow<__WgB, #ret>, ::winnow_grammar::ParseError> {
                #whole_each_fn(input, false, context, #limit_arg #(#names,)* each)
            }

            #str_each
        }
    }

    /// The buffer type of the `_each` entries of `path`, as the last type
    /// arguments of the reader's `Stream` and of the one in memory: a
    /// stream whose actions shelve reads into a buffer with a store for
    /// their text, and its steps hand it on (`shelf_body`, ADR 30); any
    /// other keeps the one buffer, whose steps get nothing beside the
    /// window.
    fn each_buffer(&self, path: &StreamPath) -> (TokenStream, TokenStream) {
        let shelving = self.shelves(&path.levels[0].rule);
        self.shelf_body.set(shelving);
        let (holes, places) = (self.holes(), self.places());
        if shelving {
            (
                quote! { , false, ::winnow_grammar::rt::Shelved #holes #places },
                quote! { , ::winnow_grammar::rt::Shelved #places },
            )
        } else {
            (self.plain_buffer(), self.plain_whole())
        }
    }

    /// The buffer type of an entry over an input all in memory that does not
    /// shelve, as [`Codegen::plain_buffer`]: nothing is dropped there.
    fn plain_whole(&self) -> TokenStream {
        let places = self.places();
        if places.is_empty() {
            return places;
        }
        quote! { , ::winnow_grammar::rt::Buf #places }
    }

    /// The last type argument of a `Stream` whose steps make errors of their
    /// own, and need to know where they lie: that of a grammar in which a
    /// `recover(…)` makes a value of what failed. No other pays for it.
    fn places(&self) -> TokenStream {
        if winnow_grammar_model::recover::makes_values(self.grammar) {
            quote! { , true }
        } else {
            quote! {}
        }
    }

    /// The buffer type of a reader entry that does not shelve, as the last
    /// type arguments of its `Stream`: the default one, unless the grammar
    /// may drop (`until(t; keep: n)`, ADR 31) - only then does the buffer
    /// keep a hole, and only then do its steps pay for it.
    fn plain_buffer(&self) -> TokenStream {
        let (holes, places) = (self.holes(), self.places());
        if holes.is_empty() && places.is_empty() {
            return quote! {};
        }
        quote! { , false, ::winnow_grammar::rt::Buf #holes #places }
    }

    /// The type argument of a buffer that may keep a hole, where the
    /// grammar may drop.
    fn holes(&self) -> TokenStream {
        if self.streams.drops {
            quote! { <::winnow_grammar::rt::Drops> }
        } else {
            quote! {}
        }
    }

    /// `parse_<rule>_reader_each_held` and the family of its items,
    /// `<rule>_item` (`rt::HeldItem`): the reader function whose `each` gets
    /// a `rt::Hold` beside every item, to keep it past the turn (ADR 29).
    fn stream_held_fn(
        &self,
        rule: &Rule,
        path: &StreamPath,
        body: &TokenStream,
        finish: &TokenStream,
        params: &[TokenStream],
    ) -> TokenStream {
        let span = Span::mixed_site();
        let Limit {
            limit, limit_param, ..
        } = self.limit();
        let places = self.places();
        let state_bound = self.state_bound();
        let vis = &rule.vis;
        let ret = &rule.return_type;
        let (kind, k, reach) = (self.stream_kind(), self.edge_k, self.reach);
        let held_fn = self.entry_name(format!("parse_{}_reader_each_held", rule.name));
        let family = format_ident!("{}_item", rule.name);
        let item = named_type(&self.stream_item_type(path));
        let family_doc = format!(
            " The items of [`parse_{0}_reader_each_held`] as a family over the lifetime\n              of the input they view (`winnow_grammar::rt::HeldItem`): a kept item is a\n              `winnow_grammar::rt::Kept<{0}_item>`.",
            rule.name
        );
        let held_doc = format!(
            " [`parse_{0}_reader_each`], showing `each` beside every item a `Hold` on the\n              buffer it views: `hold.keep(item)` is a `Kept<{0}_item>`, the item with one\n              count on that buffer, nothing copied, that outlives the turn on this thread;\n              `kept.send()` is a `Sent<{0}_item>`, `Send` where the item is, for another. The stream does not read into what a kept item views: it\n              reads on past it, and goes on in another buffer of a pool when the one it\n              reads is full, copying there only the step it has not finished. The items\n              kept may hold at most `reading.buffers` buffers the stream has done with;\n              while they do, the parse waits for a `Sent` to be dropped - keep more on the\n              parse's own thread and it fails, rather than wait for good: stay under the bound by keeping there\n              only items that began within `(reading.buffers - 1) * reading.block / 2` bytes\n              before the item just shown. A value an action between two\n              steps emits comes with a hold on no buffer: it must not borrow (ADR 29).",
            rule.name
        );
        let spare_held = spare_for(body);
        // One family for both entries of the rule.
        let family_def = if self.limited.get() {
            quote! {}
        } else {
            quote_spanned! {span=>
                #[doc = #family_doc]
                #[allow(non_camel_case_types, dead_code)]
                #vis struct #family {}

                impl ::winnow_grammar::rt::HeldItem for #family {
                    type Of<'a> = #item;
                    fn shorten<'s>(item: &'s Self::Of<'static>) -> &'s Self::Of<'s> {
                        item
                    }
                }
            }
        };
        quote_spanned! {span=>
            #family_def

            #[doc = #held_doc]
            #[allow(dead_code, non_snake_case, unused_mut, unused_variables, clippy::let_unit_value)]
            #vis fn #held_fn<__WgS: ::std::fmt::Debug + Clone #state_bound, __WgB>(
                reader: impl ::std::io::Read,
                context: &mut ::winnow_grammar::ParseContext<__WgS>,
                #limit_param
                reading: ::winnow_grammar::rt::Reading,
                #(#params,)*
                mut each: impl for<'a> FnMut(&#item, ::winnow_grammar::rt::Hold<'a, #family>) -> ::core::ops::ControlFlow<__WgB>,
            ) -> ::core::result::Result<::core::ops::ControlFlow<__WgB, #ret>, ::winnow_grammar::ParseError> {
                let mut __broken: ::core::option::Option<__WgB> = ::core::option::Option::None;
                let mut __wg_spare = #spare_held;
                #limit
                let mut __stream = ::winnow_grammar::rt::stream::Stream::<#kind, _, __WgS, #reach, false, ::winnow_grammar::rt::Pool #places>::new(
                    reader, context, reading, #k,
                );
                __stream.context().emitting = true;
                let __value = #body;
                __stream.finish(#finish)?;
                ::core::result::Result::Ok(::core::ops::ControlFlow::Continue(__value))
            }
        }
    }

    /// The code of level `j` of the path, as a block whose value is the
    /// value of the rule; its step functions go to `helpers`.
    fn stream_level(
        &self,
        path: &StreamPath,
        j: usize,
        view: &TokenStream,
        helpers: &mut TokenStream,
        each: bool,
    ) -> TokenStream {
        let span = Span::mixed_site();
        let level: &Level = &path.levels[j];
        let rule = self.rule(&level.rule);
        let v = &rule.variants[0];
        let at = level.at;
        let (prefix, prefix_cut) = self.stream_prefix(path, j, view, helpers);
        // `_each`: a prefix and a suffix hand what they emitted to `each`
        // inside their step (`step_call`), the action right after it returned.
        let item = self.stream_item_type(path);

        // --- The element at `at`: the next rule's level, or the fold.
        let (middle, middle_value) = match path.levels.get(j + 1) {
            Some(next) => {
                let inner = self.stream_level(path, j + 1, view, helpers, each);
                let ty = self.rule(&next.rule).return_type.clone();
                (quote_spanned! {span=> let __path: #ty = #inner; }, Some(ty))
            }
            None => (self.stream_fold(path, j, view, helpers, each), None),
        };
        let (binding, path_param) = match &v.pattern[at] {
            ModelPattern::RuleCall { binding, .. } => (binding.clone(), middle_value),
            ModelPattern::Fold { binding, .. } => (binding.clone(), None),
            _ => (None, None),
        };
        // The value at `at` under its name: for the suffix of a rule that
        // continues in a call, and for the action.
        let bind_path = match &binding {
            Some(b) => quote_spanned! {span=> let #b = __path; },
            None => quote! {},
        };
        let suffix = self.stream_suffix(path, j, view, helpers, binding.as_ref(), path_param);

        // --- The action, between steps, with the context.
        let ret = &rule.return_type;
        let action = &v.action;
        let action = if v.is_explicit {
            quote! { { #action } }
        } else {
            quote! { #action }
        };
        // A cut before `at` is one scope from the prefix through the suffix,
        // as the rule's sequence is in memory: what it set aside competes
        // again once the suffix matched (`Stream::cut_end`).
        let (scope_begin, scope_end) = if prefix_cut {
            let depth = format_ident!("__wg_stream_cut", span = span);
            (
                quote_spanned! {span=> let #depth = __stream.cut_depth(); },
                quote_spanned! {span=> __stream.cut_end(#depth); },
            )
        } else {
            (TokenStream::new(), TokenStream::new())
        };
        // The action names `_state` as an action in memory does: the binding
        // is the user's, not the macro's.
        let state = proc_macro2::Ident::new("_state", Span::call_site());
        // `_each`: the action emits into a sink of its own, typed by the
        // items, handed to `each` once it returned (ADR 28).
        let see_owned = if self.held_body.get() {
            quote_spanned! {span=> each(&__e, ::winnow_grammar::rt::Hold::owned()) }
        } else {
            quote_spanned! {span=> ::winnow_grammar::rt::stream::see(__again, &mut each, &__e) }
        };
        let (bind_state, deliver) = if each {
            let elided = elided_type(&item);
            (
                quote_spanned! {span=>
                    let mut __wg_emitting: ::winnow_grammar::Emitting<_, #elided> = ::winnow_grammar::Emitting {
                        cx: __stream.context(),
                        sink: ::winnow_grammar::Sink::from_spare(&mut __wg_spare),
                        // Between steps no window is lent: a shelve gives
                        // its text back (ADR 30).
                        shelf: (),
                    };
                    let #state = &mut ::winnow_grammar::Act(&mut __wg_emitting);
                },
                quote_spanned! {span=>
                    let mut __wg_sink = __wg_emitting.sink;
                    for __e in __wg_sink.drain() {
                        if let ::core::ops::ControlFlow::Break(__b) = #see_owned {
                            return ::core::result::Result::Ok(::core::ops::ControlFlow::Break(__b));
                        }
                    }
                    __wg_sink.recycle(&mut __wg_spare);
                },
            )
        } else {
            (
                quote_spanned! {span=> let #state = __stream.context(); },
                TokenStream::new(),
            )
        };
        quote_spanned! {span=>
            {
                #scope_begin
                #prefix
                #middle
                #bind_path
                #suffix
                #scope_end
                #bind_state
                let __r: ::winnow::Result<#ret, ::winnow::error::ErrMode<::winnow_grammar::ParseError>> =
                    (|| ::core::result::Result::Ok(#action))();
                let __level = match __r {
                    ::core::result::Result::Ok(v) => v,
                    ::core::result::Result::Err(e) => {
                        return ::core::result::Result::Err(::winnow_grammar::rt::stream::action_error(e))
                    }
                };
                #deliver
                __level
            }
        }
    }

    /// The prefix step of level `j`: the entry point's skip at the top, the
    /// rule's own at its start, its elements before `at`, and the skip
    /// before the element at `at`. Its function goes to `helpers`; returned
    /// are the statement that runs it and whether it has a cut.
    fn stream_prefix(
        &self,
        path: &StreamPath,
        j: usize,
        view: &TokenStream,
        helpers: &mut TokenStream,
    ) -> (TokenStream, bool) {
        let ws = self.ws();
        let span = Span::mixed_site();
        let level: &Level = &path.levels[j];
        let rule = self.rule(&level.rule);
        let v = &rule.variants[0];
        let at = level.at;
        let lexical = rule.is_lexical;
        let input = &self.input_ident;
        let skip = if self.ws_empty {
            quote! {}
        } else {
            quote_spanned! {span=> ::winnow_grammar::rt::skip_trivia(#ws, #input)?; }
        };
        let params = value_params(rule);
        let prefix_fn = self.step_name(format!("__stream_{}_{}_prefix", path.levels[0].rule, j));
        let mut steps = TokenStream::new();
        if j == 0 {
            steps.extend(skip.clone());
        }
        if !lexical {
            steps.extend(skip);
        }
        // A cut here holds into the suffix, so its scope is not closed here:
        // the driver closes it after the suffix (`scope_begin`/`scope_end`).
        steps.extend(self.generate_sequence_steps_unscoped(&v.pattern[..at], false, lexical));
        // The skip before the element at `at`: under the prefix's cut, if
        // it has one, as in memory.
        let prefix_cut = v.pattern[..at]
            .iter()
            .any(|p| matches!(p, ModelPattern::Cut(_)));
        if !lexical && at > 0 {
            steps.extend(self.skip_stmt(input, prefix_cut));
        }
        let next_params = match path.levels.get(j + 1) {
            Some(next) => value_params(self.rule(&next.rule)),
            None => Vec::new(),
        };
        let next_args: Vec<TokenStream> = match &v.pattern[at] {
            ModelPattern::RuleCall { args, .. } if j + 1 < path.levels.len() => args
                .iter()
                .map(|a| self.generate_argument_expr(a, lexical))
                .collect(),
            _ => Vec::new(),
        };
        let (c_names, c_types) = (names(&level.carried), types(&level.carried));
        let a_types = types(&next_params);
        let p_typed = typed(&params);
        let (input_ty, rt_error, state_bound) =
            (self.input_ty(), self.rt_error(), self.state_bound());
        let emits_bound = self.path_emits_bound(path);
        *self.current_rule.borrow_mut() = level.rule.clone();
        helpers.extend(quote_spanned! {span=>
            #[allow(dead_code, non_snake_case, unused_variables, unused_mut, clippy::let_unit_value)]
            fn #prefix_fn<'a, __WgC: ::winnow_grammar::Ctx<State: ::std::fmt::Debug + Clone #state_bound> #emits_bound, __WgEr: #rt_error>(
                #input: &mut #input_ty,
                #(#p_typed),*
            ) -> ::winnow::Result<((#(#c_types,)*), (#(#a_types,)*)), ::winnow::error::ErrMode<__WgEr>> {
                use ::winnow::Parser;
                use ::winnow::prelude::*;
                #steps
                ::core::result::Result::Ok(((#(#c_names,)*), (#(#next_args,)*)))
            }
        });
        let a_names = names(&next_params);
        let rules = path_rules(path, j);
        let prefix_call = step_call(
            view,
            &prefix_fn,
            &clones(&params),
            self.plain_calls.get(),
            (
                self.each_body.get(),
                self.held_body.get(),
                self.shelf_body.get(),
            ),
            &self.passes(),
        );
        let prefix_keep = step_keep(
            &self.stream_kind(),
            view,
            &prefix_fn,
            &clones(&params),
            self.async_body.get(),
            &self.passes(),
        );
        let stopped = chunk_stopped(self.each_body.get());
        let chunk = chunk_fn(self.each_body.get());
        let step = awaited(
            self.async_body.get(),
            quote_spanned! {span=> __stream.#chunk(&[#(#rules),*], #prefix_call, #prefix_keep) },
        );
        let prefix = quote_spanned! {span=>
            let __wg_chunk = #step;
            #stopped
            let ((#(#c_names,)*), (#(#a_names,)*)) = __wg_chunk?;
        };
        (prefix, prefix_cut)
    }

    /// The suffix step of level `j`: its elements after `at`, after the
    /// skip before the first. It takes the rule's parameters, what the
    /// prefix carried and the value at `at` (when that is bound and is the
    /// next level's); its function goes to `helpers`, the statement that
    /// runs it is returned.
    fn stream_suffix(
        &self,
        path: &StreamPath,
        j: usize,
        view: &TokenStream,
        helpers: &mut TokenStream,
        binding: Option<&syn::Ident>,
        path_param: Option<syn::Type>,
    ) -> TokenStream {
        let span = Span::mixed_site();
        let level: &Level = &path.levels[j];
        let rule = self.rule(&level.rule);
        let v = &rule.variants[0];
        let at = level.at;
        let lexical = rule.is_lexical;
        let input = &self.input_ident;
        let suffix_fn = self.step_name(format!("__stream_{}_{}_suffix", path.levels[0].rule, j));
        let suffix_pats = &v.pattern[at + 1..];
        let cut = v.pattern[..=at]
            .iter()
            .any(|p| matches!(p, ModelPattern::Cut(_)));
        let mut steps = TokenStream::new();
        if !lexical && !suffix_pats.is_empty() {
            steps.extend(self.skip_stmt(input, cut));
        }
        steps.extend(self.generate_sequence_steps(suffix_pats, cut, lexical));
        let returned = &level.returned;
        let (r_names, r_types) = (names(returned), types(returned));
        let mut s_in = value_params(rule);
        s_in.extend(level.carried.iter().cloned());
        if let (Some(b), Some(ty)) = (binding, path_param) {
            s_in.push((b.clone(), ty));
        }
        let s_typed = typed(&s_in);
        let (input_ty, rt_error, state_bound) =
            (self.input_ty(), self.rt_error(), self.state_bound());
        let emits_bound = self.path_emits_bound(path);
        *self.current_rule.borrow_mut() = level.rule.clone();
        helpers.extend(quote_spanned! {span=>
            #[allow(dead_code, non_snake_case, unused_variables, unused_mut, clippy::let_unit_value)]
            fn #suffix_fn<'a, __WgC: ::winnow_grammar::Ctx<State: ::std::fmt::Debug + Clone #state_bound> #emits_bound, __WgEr: #rt_error>(
                #input: &mut #input_ty,
                #(#s_typed),*
            ) -> ::winnow::Result<(#(#r_types,)*), ::winnow::error::ErrMode<__WgEr>> {
                use ::winnow::Parser;
                use ::winnow::prelude::*;
                #steps
                ::core::result::Result::Ok((#(#r_names,)*))
            }
        });
        let rules = path_rules(path, j);
        let suffix_call = step_call(
            view,
            &suffix_fn,
            &clones(&s_in),
            self.plain_calls.get(),
            (
                self.each_body.get(),
                self.held_body.get(),
                self.shelf_body.get(),
            ),
            &self.passes(),
        );
        let suffix_keep = step_keep(
            &self.stream_kind(),
            view,
            &suffix_fn,
            &clones(&s_in),
            self.async_body.get(),
            &self.passes(),
        );
        let stopped = chunk_stopped(self.each_body.get());
        let chunk = chunk_fn(self.each_body.get());
        let step = awaited(
            self.async_body.get(),
            quote_spanned! {span=> __stream.#chunk(&[#(#rules),*], #suffix_call, #suffix_keep) },
        );
        quote_spanned! {span=>
            let __wg_chunk = #step;
            #stopped
            let (#(#r_names,)*) = __wg_chunk?;
        }
    }

    /// Emits the two helpers of a streamed fold: the item parser (with the
    /// separator before it, past the first item) and the identity function
    /// that makes the step take items of any buffer's lifetime. Returns
    /// whether the step changes its accumulator in place.
    #[expect(
        clippy::too_many_arguments,
        reason = "the parts of one fold, taken apart by the caller"
    )]
    fn stream_fold_fns(
        &self,
        stream_rule: &str,
        item_rule: &str,
        pattern: &ModelPattern,
        sep: Option<&ModelPattern>,
        step: &syn::Expr,
        lexical: bool,
        helpers: &mut TokenStream,
    ) -> bool {
        let ws = self.ws();
        let span = Span::mixed_site();
        let item_rule = self.rule(item_rule);
        let input = &self.input_ident;
        let input_ty = self.input_ty();
        let rt_error = self.rt_error();
        let state_bound = self.state_bound();
        let emits_bound = {
            let items = self.rule_emit_items(stream_rule);
            let shelves = self.shelves_bound(stream_rule);
            quote! { #(+ ::winnow_grammar::Emits<#items>)* #shelves }
        };
        let item_ret = &item_rule.return_type;
        let item_inner = self.inner_name(&item_rule.name.to_string(), self.edge_copy());
        let item_fn = self.step_name(format!("__stream_{}_item", stream_rule));
        let step_fn = self.step_name(format!("__stream_{}_step", stream_rule));
        let a_names: Vec<syn::Ident> = (0..item_rule.params.len())
            .map(|i| format_ident!("__a{}", i, span = span))
            .collect();
        let a_types: Vec<&syn::Type> = item_rule
            .params
            .iter()
            .map(|p| p.ty.as_ref().expect("value parameter"))
            .collect();
        let skip = if lexical || self.ws_empty {
            quote! {}
        } else {
            quote_spanned! {span=> ::winnow_grammar::rt::skip_trivia(#ws, #input)?; }
        };
        // A separator comes before every item but the first, and is taken
        // only with the item after it, as in memory.
        let sep_param = if sep.is_some() {
            quote_spanned! {span=> __sep: bool, }
        } else {
            quote! {}
        };
        let sep_parse = match sep {
            Some(sep) => {
                let sep_parser = self.generate_parser_expr(sep, lexical, true);
                quote_spanned! {span=>
                    if __sep {
                        #skip
                        let mut __s = #sep_parser;
                        ::winnow::Parser::parse_next(&mut __s, #input)?;
                    }
                }
            }
            None => quote! {},
        };
        let item_parser = self.edge(
            quote_spanned! {span=>
                (|i: &mut #input_ty| #item_inner(i, #(::core::clone::Clone::clone(&#a_names)),*))
            },
            Some(pattern),
        );
        // A step whose accumulator is written `&mut` changes it in place, as
        // in the fold everywhere else (ADR 24 §11).
        let in_place = matches!(
            step,
            syn::Expr::Closure(c) if matches!(
                c.inputs.first(),
                Some(syn::Pat::Type(t)) if matches!(&*t.ty, syn::Type::Reference(r) if r.mutability.is_some())
            )
        );
        let step_bound = if in_place {
            quote! { for<'a> FnMut(&mut A, #item_ret) }
        } else {
            quote! { for<'a> FnMut(A, #item_ret) -> A }
        };
        let item_body = quote_spanned! {span=>
            #sep_parse
            #skip
            let mut __p = #item_parser;
            ::winnow::Parser::parse_next(&mut __p, #input)
        };
        helpers.extend(quote_spanned! {span=>
            #[allow(dead_code, non_snake_case, unused_variables, unused_mut)]
            fn #item_fn<'a, __WgC: ::winnow_grammar::Ctx<State: ::std::fmt::Debug + Clone #state_bound> #emits_bound, __WgEr: #rt_error>(
                #input: &mut #input_ty,
                #sep_param
                #(#a_names: #a_types),*
            ) -> ::winnow::Result<#item_ret, ::winnow::error::ErrMode<__WgEr>> {
                use ::winnow::Parser;
                // A constant: the fast pass is compiled without it.
                if <__WgEr as ::winnow_grammar::Diagnostics>::RECORDING {
                    return ::winnow_grammar::rt::stream::diagnosed_item(#input, |#input: &mut #input_ty| { #item_body });
                }
                #item_body
            }

            /// Makes the step take an item of any input's lifetime: the
            /// items of a stream come from many buffers.
            #[allow(dead_code, non_snake_case)]
            fn #step_fn<A, F: #step_bound>(_: &::core::option::Option<A>, f: F) -> F {
                f
            }
        });
        in_place
    }

    /// The fold of the last rule of the path: `__path` is its value.
    fn stream_fold(
        &self,
        path: &StreamPath,
        j: usize,
        view: &TokenStream,
        helpers: &mut TokenStream,
        each: bool,
    ) -> TokenStream {
        let span = Span::mixed_site();
        let level = &path.levels[j];
        let rule = self.rule(&level.rule);
        let stream_rule = &path.levels[0].rule;
        let lexical = rule.is_lexical;
        let rules: Vec<&str> = path.levels[..=j].iter().map(|l| l.rule.as_str()).collect();
        let ModelPattern::Fold {
            pattern,
            init,
            step,
            sep,
            min,
            max,
            computed,
            ..
        } = &rule.variants[0].pattern[level.at]
        else {
            unreachable!("the model checked that the path ends in a fold")
        };
        let ModelPattern::RuleCall {
            rule_path, args, ..
        } = &**pattern
        else {
            unreachable!("the model checked that a streamed fold's item is a rule call")
        };
        let item_rule = rule_path.segments.last().unwrap().ident.to_string();
        let item_fn = self.step_name(format!("__stream_{}_item", stream_rule));
        let step_fn = self.step_name(format!("__stream_{}_step", stream_rule));
        let held_view = self.held_view();
        let in_place = self.stream_fold_fns(
            stream_rule,
            &item_rule,
            pattern,
            sep.as_deref(),
            step,
            lexical,
            helpers,
        );
        let sep_arg = if sep.is_some() {
            quote_spanned! {span=> __item > 1, }
        } else {
            quote! {}
        };
        let args: Vec<TokenStream> = args
            .iter()
            .map(|a| self.generate_argument_expr(a, lexical))
            .collect();
        let apply = if in_place {
            quote_spanned! {span=>
                __step(__acc.as_mut().expect("the accumulator is there"), __v);
            }
        } else {
            quote_spanned! {span=>
                let __a = __acc.take().expect("the accumulator is there");
                __acc = ::core::option::Option::Some(__step(__a, __v));
            }
        };
        let held = self.held_body.get();
        // Where no action below the stream rule emits or shelves, an item
        // parses on the window as it is: no `Emitting` context, no sink to
        // drain and give back. Wrapped, every item paid for both - about 60
        // instructions an item, a fifth of a short item's step (Nikaia
        // issue 3469).
        let sink = each && (!self.rule_emit_items(stream_rule).is_empty() || self.shelf_body.get());
        let (tap, untap, stopped) = each_tap(each, sink, held);
        let shelf_param = shelf_param(held, self.shelf_body.get());
        let (bounds, at_max, short) =
            fold_bounds(computed.as_deref(), *min, *max, self.async_body.get());
        let item_keep = item_keep(
            (&self.stream_kind(), view),
            &item_fn,
            &sep_arg,
            &args,
            &at_max_check(computed.as_deref(), *max, quote! { () }),
            self.async_body.get(),
            &self.passes(),
        );
        // The step is always taken into the reader's loop: called, it was a
        // frame of its own around the item rule every item, once that rule's
        // tracked copy had one caller and was taken into it. Its fast pass
        // runs with `EdgeEmpty`, so that what the tracked copy reaches is
        // compiled apart from the plain copy (ADR 27 §3, *Per-mode copies*).
        let parse_item = self.item_parse(sink, &item_fn, &sep_arg, &args);
        let items = quote_spanned! {span=>
            __stream.items(&[#(#rules),*], &mut __n, #[inline(always)] |input: &mut #held_view, pass: &::winnow_grammar::rt::stream::Pass, __item: usize, #shelf_param| {
                #at_max
                #parse_item
                if ::winnow_grammar::rt::stream::commit(input, pass) {
                    #tap
                    #apply
                    ::core::result::Result::Ok(true)
                } else {
                    #untap
                    ::core::result::Result::Ok(false)
                }
            }, #item_keep)
        };
        let items = items_loop(self.async_body.get(), items);
        quote_spanned! {span=>
            #bounds
            let mut __acc = ::core::option::Option::Some((#init)());
            let mut __step = #step_fn(&__acc, #step);
            let mut __n = 0usize;
            #items
            #stopped
            #short
            let __path = __acc.take().expect("the accumulator is there");
        }
    }

    /// The item step's call of its item function, binding `__v`. Under
    /// `_each`, where an action below the stream rule emits or shelves
    /// (`sink`), the item parses with a sink for what its actions emit, typed
    /// by the items with the window's lifetime, bound as `__wg_sink`; the
    /// tap hands it to `each` before the item, where the fold takes it
    /// (ADR 28).
    fn item_parse(
        &self,
        sink: bool,
        item_fn: &syn::Ident,
        sep_arg: &TokenStream,
        args: &[TokenStream],
    ) -> TokenStream {
        let span = Span::mixed_site();
        let Passes {
            edge,
            slow,
            restart,
            ..
        } = self.passes();
        let plain_item = self.plain_item_call(item_fn, sep_arg, args);
        let parse = quote_spanned! {span=>
            #plain_item if pass.diagnose() {
                #item_fn::<_, #slow>(input, #sep_arg #(#args),*)
                    .map_err(::winnow_grammar::rt::stream::Fail::from)?
            } else {
                #item_fn::<_, #edge>(input, #sep_arg #(#args),*)
                    .map_err(::winnow_grammar::rt::stream::Fail::from)?
            }
        };
        if sink {
            let shelf = shelf_arg(self.shelf_body.get());
            quote_spanned! {span=>
                let (__r, mut __wg_sink) = ::winnow_grammar::rt::stream::emitting(input, &mut __wg_spare, #shelf, #[inline(always)] |input| {
                    ::core::result::Result::<_, ::winnow_grammar::rt::stream::Fail>::Ok({ #restart #parse })
                });
                // An item that fails gives the room back too: at the end of
                // every window one does.
                let __v = match __r {
                    ::core::result::Result::Ok(__v) => __v,
                    ::core::result::Result::Err(__e) => {
                        __wg_sink.recycle(&mut __wg_spare);
                        return ::core::result::Result::Err(__e);
                    }
                };
            }
        } else {
            quote_spanned! {span=> #restart let __v = #parse; }
        }
    }

    /// With the input all there, the item function from the plain rules, as
    /// for a step (`step_call`): the start of an `if … else` before the
    /// tracked calls, or nothing where the grammar has one copy.
    fn plain_item_call(
        &self,
        item_fn: &syn::Ident,
        sep_arg: &TokenStream,
        args: &[TokenStream],
    ) -> TokenStream {
        if !self.plain_items.get() {
            return quote! {};
        }
        let span = Span::mixed_site();
        let Passes { fast, slow, .. } = self.passes();
        let fp = format_ident!("{}_plain", item_fn, span = span);
        quote_spanned! {span=>
            if pass.last() {
                if pass.diagnose() {
                    #fp::<_, #slow>(input, #sep_arg #(#args),*)
                        .map_err(::winnow_grammar::rt::stream::Fail::from)?
                } else {
                    #fp::<_, #fast>(input, #sep_arg #(#args),*)
                        .map_err(::winnow_grammar::rt::stream::Fail::from)?
                }
            } else
        }
    }

    /// The type of the items of a path's fold: its item rule's.
    pub fn stream_item_type(&self, path: &StreamPath) -> syn::Type {
        let level = path.levels.last().expect("a path has a level");
        let ModelPattern::Fold { pattern, .. } =
            &self.rule(&level.rule).variants[0].pattern[level.at]
        else {
            unreachable!("the model checked that the path ends in a fold")
        };
        let ModelPattern::RuleCall { rule_path, .. } = &**pattern else {
            unreachable!("the model checked that a streamed fold's item is a rule call")
        };
        self.rule(&rule_path.segments.last().unwrap().ident.to_string())
            .return_type
            .clone()
    }

    /// The stream's `rt::stream::Kind`.
    fn stream_kind(&self) -> TokenStream {
        if self.is_bytes() {
            quote! { ::winnow_grammar::rt::stream::Bytes }
        } else {
            quote! { ::winnow_grammar::rt::stream::Text }
        }
    }

    /// The input of the item loop: it holds the context for the window's
    /// length (`rt::stream::Held`), so that the loop keeps its fields at
    /// fixed places instead of behind the pointer it is lent through.
    fn held_view(&self) -> TokenStream {
        if self.is_bytes() {
            quote! { ::winnow_grammar::ParseBytes<'_, __WgS> }
        } else {
            quote! { ::winnow_grammar::ParseInput<'_, __WgS> }
        }
    }

    /// The input of one step.
    fn stream_view(&self) -> TokenStream {
        if self.is_bytes() {
            quote! { ::winnow_grammar::ParseBytesOf<'_, &mut ::winnow_grammar::ParseContext<__WgS>> }
        } else {
            quote! { ::winnow_grammar::ParseInputOf<'_, &mut ::winnow_grammar::ParseContext<__WgS>> }
        }
    }

    fn rule(&self, name: &str) -> &Rule {
        self.grammar
            .rules
            .iter()
            .find(|r| r.name == name)
            .expect("the model checked the path")
    }
}

/// A value parameter or carried value of a step function: name and type.
type Value = (syn::Ident, syn::Type);

/// The parameters of a rule on a stream path, which are all values.
/// How a reader function starts `__wg_spare`, the room of its steps'
/// sinks: from the thread's keep (`Spare::kept`) where `body` uses it, and
/// empty where it does not - a parse with no sink, a fold only, would
/// reach the thread's keep for nothing, at every parse.
fn spare_for(body: &TokenStream) -> TokenStream {
    fn uses(tokens: TokenStream) -> bool {
        tokens.into_iter().any(|t| match t {
            proc_macro2::TokenTree::Ident(i) => i == "__wg_spare",
            proc_macro2::TokenTree::Group(g) => uses(g.stream()),
            _ => false,
        })
    }
    if uses(body.clone()) {
        quote! { ::winnow_grammar::Spare::kept() }
    } else {
        quote! { ::winnow_grammar::Spare::new() }
    }
}

fn value_params(rule: &Rule) -> Vec<Value> {
    rule.params
        .iter()
        .map(|p| (p.name.clone(), p.ty.clone().expect("value parameter")))
        .collect()
}

/// `name: Type` for each value, as parameters.
fn typed(vals: &[Value]) -> Vec<TokenStream> {
    vals.iter().map(|(n, t)| quote! { #n: #t }).collect()
}

/// The names of the values.
fn names(vals: &[Value]) -> Vec<syn::Ident> {
    vals.iter().map(|(n, _)| n.clone()).collect()
}

/// The types of the values.
fn types(vals: &[Value]) -> Vec<syn::Type> {
    vals.iter().map(|(_, t)| t.clone()).collect()
}

/// A clone of each value, as arguments.
fn clones(vals: &[Value]) -> Vec<TokenStream> {
    vals.iter()
        .map(|(n, _)| quote! { ::core::clone::Clone::clone(&#n) })
        .collect()
}

/// The rules of the path down to level `j`, for the stream's error context.
fn path_rules(path: &StreamPath, j: usize) -> Vec<&str> {
    path.levels[..=j].iter().map(|l| l.rule.as_str()).collect()
}

/// The documentation of a slice entry: `reader`, over an input all in
/// memory.
fn slice_doc(reader: &str) -> String {
    format!(
        " [`{reader}`] over an input that is all in memory: every step knows it has the\n \
         rest of the input and runs the plain parsers. Its passes are those of the parse\n \
         in memory (ADR 17): a fast pass and, only if that fails, a diagnosing one."
    )
}

/// The closure `Stream::chunk` runs a step function `f` with: in the
/// diagnosing pass with `ParseError`, otherwise with `EmptyError`.
fn step_call(
    view: &TokenStream,
    f: &syn::Ident,
    args: &[TokenStream],
    plain: bool,
    (each, held, shelving): (bool, bool, bool),
    passes: &Passes,
) -> TokenStream {
    let span = Span::mixed_site();
    let Passes {
        fast,
        edge,
        slow,
        restart,
    } = passes;
    // With the input all there, the step function from the plain rules:
    // the end of the window cannot be what a parse depended on.
    let plain_call = if plain {
        let fp = format_ident!("{}_plain", f, span = span);
        quote_spanned! {span=>
            if pass.last() {
                return if pass.diagnose() {
                    #fp::<_, #slow>(input, #(#args),*)
                        .map_err(::winnow_grammar::rt::stream::Fail::from)
                } else {
                    #fp::<_, #fast>(input, #(#args),*)
                        .map_err(::winnow_grammar::rt::stream::Fail::from)
                };
            }
        }
    } else {
        quote! {}
    };
    let call = quote_spanned! {span=>
        #restart
        #plain_call
        if pass.diagnose() {
            #f::<_, #slow>(input, #(#args),*)
                .map_err(::winnow_grammar::rt::stream::Fail::from)
        } else {
            #f::<_, #edge>(input, #(#args),*)
                .map_err(::winnow_grammar::rt::stream::Fail::from)
        }
    };
    if !each {
        return quote_spanned! {span=>
            |input: &mut #view, pass: &::winnow_grammar::rt::stream::Pass, _: usize| {
                #call
            }
        };
    }
    let see = see_call(held, &quote_spanned! {Span::mixed_site()=> __e });
    let shelf = shelf_param(held, shelving);
    let shelf_arg = shelf_arg(shelving);
    // `_each`: the step parses with a sink for what its actions emit, typed
    // by the items with the window's lifetime, and hands it to `each` where
    // the stream takes the attempt - inside the step, while the window it
    // views is there (ADR 28); the probe finds out whether a window the
    // attempt touched the end of is the last (`Stream::chunk_each`). A
    // `Break` there ends the parse: kept in `__broken`, returned once
    // `chunk_each` came back.
    quote_spanned! {span=>
        |input: &mut #view, pass: &::winnow_grammar::rt::stream::Pass, _: usize, #shelf, __wg_probe: ::core::option::Option<&mut ::winnow_grammar::rt::stream::Probe<'_>>| {
            let (__r, mut __wg_sink) = ::winnow_grammar::rt::stream::emitting(input, &mut __wg_spare, #shelf_arg, |input| { #call });
            if __r.is_ok() && !__wg_sink.is_empty() && ::winnow_grammar::rt::stream::taken(input, pass, __wg_probe) {
                for __e in __wg_sink.drain() {
                    if let ::core::ops::ControlFlow::Break(__b) = #see {
                        __broken = ::core::option::Option::Some(__b);
                        return ::core::result::Result::Err(::winnow_grammar::rt::stream::Fail::Stop);
                    }
                }
            }
            __wg_sink.recycle(&mut __wg_spare);
            __r
        }
    }
}

/// The runtime function that boxes a replay: `replayer_send` in the body of
/// an async entry, whose `Deferred` stream keeps it in a `Send` box so that
/// the entry's future is `Send` where its source, state and arguments are.
fn replayer_fn(send: bool) -> syn::Ident {
    let name = if send { "replayer_send" } else { "replayer" };
    syn::Ident::new(name, Span::mixed_site())
}

/// The item of a streamed fold as the diagnosing pass parses it again
/// (`rt::stream::Replayer`): its arguments as they are when the fold ends,
/// nothing taken.
fn item_keep(
    (kind, view): (&TokenStream, &TokenStream),
    item_fn: &syn::Ident,
    sep_arg: &TokenStream,
    args: &[TokenStream],
    at_max: &TokenStream,
    send: bool,
    passes: &Passes,
) -> TokenStream {
    let span = Span::mixed_site();
    let Passes { slow, restart, .. } = passes;
    let names: Vec<syn::Ident> = (0..args.len())
        .map(|i| format_ident!("__wg_keep{}", i, span = span))
        .collect();
    let replayer = replayer_fn(send);
    quote_spanned! {span=>
        || {
            #(let #names = #args;)*
            ::winnow_grammar::rt::stream::#replayer::<#kind, __WgS, _, _>(
                move |input: &mut #view, _: &::winnow_grammar::rt::stream::Pass, __item: usize| {
                    #restart
                    #at_max
                    #item_fn::<_, #slow>(
                        input, #sep_arg #(::core::clone::Clone::clone(&#names)),*
                    )
                    .map(|_| ())
                    .map_err(::winnow_grammar::rt::stream::Fail::from)
                },
            )
        }
    }
}

/// What [`step_call`] runs, as the diagnosing pass runs it again
/// (`rt::stream::Replayer`): the arguments taken once, when the stream asks,
/// and cloned for every replay.
fn step_keep(
    kind: &TokenStream,
    view: &TokenStream,
    f: &syn::Ident,
    args: &[TokenStream],
    send: bool,
    passes: &Passes,
) -> TokenStream {
    let span = Span::mixed_site();
    let Passes { slow, restart, .. } = passes;
    let names: Vec<syn::Ident> = (0..args.len())
        .map(|i| format_ident!("__wg_keep{}", i, span = span))
        .collect();
    let replayer = replayer_fn(send);
    quote_spanned! {span=>
        || {
            #(let #names = #args;)*
            ::winnow_grammar::rt::stream::#replayer::<#kind, __WgS, _, _>(
                move |input: &mut #view, _: &::winnow_grammar::rt::stream::Pass, _: usize| {
                    #restart
                    #f::<_, #slow>(
                        input, #(::core::clone::Clone::clone(&#names)),*
                    )
                    .map_err(::winnow_grammar::rt::stream::Fail::from)
                },
            )
        }
    }
}

/// The bounds of a streamed fold, as the code before its loop (computed
/// sides, ADR 26 D3), the check that ends it at `max`, and the check after
/// it that fails short of `min`.
fn fold_bounds(
    computed: Option<&FoldBounds>,
    min: usize,
    max: Option<usize>,
    deferred: bool,
) -> (TokenStream, TokenStream, TokenStream) {
    let span = Span::mixed_site();
    // A deferring stream's `short` may stop for the rest of a token: the
    // complete error comes back from the read.
    let fail = if deferred {
        quote_spanned! {span=>
            loop {
                let __wg_e = __stream.short();
                if !__stream.pending() {
                    return ::core::result::Result::Err(__wg_e);
                }
                __stream.refill(&mut source).await?;
            }
        }
    } else {
        quote_spanned! {span=>
            return ::core::result::Result::Err(__stream.short());
        }
    };
    // Computed sides (ADR 26 D3) are evaluated once, before the first
    // item; a `min` above the `max` fails as too few items would.
    let bounds = match computed {
        Some(c) => {
            let lo = match &c.min {
                Some(e) => quote_spanned! {span=> #e },
                None => quote_spanned! {span=> #min },
            };
            let hi = match (&c.max, max) {
                (Some(e), _) => quote_spanned! {span=> ::core::option::Option::Some(#e) },
                (None, Some(m)) => quote_spanned! {span=> ::core::option::Option::Some(#m) },
                (None, None) => quote_spanned! {span=> ::core::option::Option::None::<usize> },
            };
            quote_spanned! {span=>
                let (__lo, __hi) = match ::winnow_grammar::rt::bounds(#lo, #hi) {
                    ::core::option::Option::Some(__b) => __b,
                    ::core::option::Option::None => {
                        #fail
                    }
                };
            }
        }
        None => quote! {},
    };
    // `max = N`: the fold takes no item past the N-th.
    let at_max = at_max_check(computed, max, quote! { false });
    // `min = N`: fewer items fail the parse with what the next one
    // expected, as in memory.
    let short = if computed.is_some() {
        quote_spanned! {span=>
            if __n < __lo {
                #fail
            }
        }
    } else if min > 0 {
        quote_spanned! {span=>
            if __n < #min {
                #fail
            }
        }
    } else {
        quote! {}
    };
    (bounds, at_max, short)
}

/// The loop of a fold's items step, `items` the call: while it took an
/// item. A deferring stream's items stop for every read: the step is called
/// again after it, and goes on with the item it stopped at.
fn items_loop(deferred: bool, items: TokenStream) -> TokenStream {
    let span = Span::mixed_site();
    if !deferred {
        return quote_spanned! {span=>
            while #items? {}
        };
    }
    let items = awaited(true, items);
    quote_spanned! {span=>
        loop {
            let __wg_more = #items?;
            if !__wg_more {
                break;
            }
        }
    }
}

/// `call`, a step of the stream; for a deferring stream (`async_body`),
/// called again after each read it stops for ([`Stream::pending`]), until
/// it returns what it parsed.
fn awaited(deferred: bool, call: TokenStream) -> TokenStream {
    if !deferred {
        return call;
    }
    let span = Span::mixed_site();
    quote_spanned! {span=>
        loop {
            let __wg_r = #call;
            match __wg_r {
                ::core::result::Result::Err(_) if __stream.pending() => {
                    __stream.refill(&mut source).await?;
                }
                __wg_r => break __wg_r,
            }
        }
    }
}

/// The check that ends a streamed fold at `max = N`: past the N-th item the
/// item step returns `Ok(value)` before parsing.
fn at_max_check(
    computed: Option<&FoldBounds>,
    max: Option<usize>,
    value: TokenStream,
) -> TokenStream {
    let span = Span::mixed_site();
    match (computed, max) {
        (Some(_), _) => quote_spanned! {span=>
            if let ::core::option::Option::Some(__m) = __hi {
                if __item > __m {
                    return ::core::result::Result::Ok(#value);
                }
            }
        },
        (None, Some(m)) => quote_spanned! {span=>
            if __item > #m {
                return ::core::result::Result::Ok(#value);
            }
        },
        (None, None) => quote! {},
    }
}

/// For `_each`: the check that hands each item to the caller before the
/// step takes it (and stops the parse on `Break`), what gives the sink's
/// room back where the item is not taken, and the check after the loop that
/// returns that `Break`. Empty otherwise.
fn each_tap(each: bool, sink: bool, held: bool) -> (TokenStream, TokenStream, TokenStream) {
    let see_e = see_call(held, &quote_spanned! {Span::mixed_site()=> __e });
    let see_v = see_call(held, &quote_spanned! {Span::mixed_site()=> __v });
    let span = Span::mixed_site();
    let stopped = quote_spanned! {span=>
        if let ::core::option::Option::Some(__b) = __broken.take() {
            return ::core::result::Result::Ok(::core::ops::ControlFlow::Break(__b));
        }
    };
    if !each {
        return (quote! {}, quote! {}, quote! {});
    }
    // `_reader_each`: the caller sees the item before the step takes it,
    // and may stop the parse there (ADR 28).
    let see_item = quote_spanned! {span=>
        if let ::core::ops::ControlFlow::Break(__b) = #see_v {
            __broken = ::core::option::Option::Some(__b);
            return ::core::result::Result::Err(::winnow_grammar::rt::stream::Fail::Stop);
        }
    };
    // With no sink (`item_parse`) nothing was emitted: the caller sees the
    // item alone, and there is no room to give back.
    if !sink {
        return (see_item, quote! {}, stopped);
    }
    // With one, before the item, what its parse emitted.
    (
        quote_spanned! {span=>
            for __e in __wg_sink.drain() {
                if let ::core::ops::ControlFlow::Break(__b) = #see_e {
                    __broken = ::core::option::Option::Some(__b);
                    return ::core::result::Result::Err(::winnow_grammar::rt::stream::Fail::Stop);
                }
            }
            __wg_sink.recycle(&mut __wg_spare);
            #see_item
        },
        quote_spanned! {span=> __wg_sink.recycle(&mut __wg_spare); },
        stopped,
    )
}

/// The parameter of a step closure that takes what the stream's buffer
/// hands it of the window's buffer (`rt::Buffer::Shelf`): the pool's
/// `Shelf` in a held parse, for the `Hold` of its items and the text its
/// actions shelve; the store of `rt::Shelved` in another `_each` entry of
/// a stream that shelves (ADR 30); `()` - no argument at all once compiled
/// - for the one buffer of every other entry.
fn shelf_param(held: bool, shelving: bool) -> TokenStream {
    let span = Span::mixed_site();
    if held {
        quote_spanned! {span=> __wg_shelf: ::winnow_grammar::rt::stream::Shelf<'_> }
    } else if shelving {
        quote_spanned! {span=> __wg_shelf: &::winnow_grammar::rt::Texts }
    } else {
        quote_spanned! {span=> _: () }
    }
}

/// The shelf a step's actions shelve on, for `rt::stream::emitting`: the
/// step's, where the stream shelves (ADR 30); `()` otherwise, which costs
/// nothing - a held parse that does not shelve passes its `Shelf` to the
/// `Hold` alone.
fn shelf_arg(shelving: bool) -> TokenStream {
    let span = Span::mixed_site();
    if shelving {
        quote_spanned! {span=> __wg_shelf }
    } else {
        quote_spanned! {span=> () }
    }
}

/// The call that shows `each` the value `v` a step took: with a `Hold` on
/// the step's buffer in a held parse, otherwise unless the slice entry's
/// second pass has shown it (`rt::stream::see`).
fn see_call(held: bool, v: &TokenStream) -> TokenStream {
    let span = Span::mixed_site();
    if held {
        quote_spanned! {span=> each(&#v, ::winnow_grammar::rt::Hold::new(__wg_shelf)) }
    } else {
        quote_spanned! {span=> ::winnow_grammar::rt::stream::see(__again, &mut each, &#v) }
    }
}

/// The type of the items with every lifetime named `'a`, an elided one too:
/// the `Of<'a>` of a held parse's item family, and its `each`'s item.
fn named_type(item: &syn::Type) -> syn::Type {
    use syn::visit_mut::VisitMut;
    struct Name;
    impl VisitMut for Name {
        fn visit_lifetime_mut(&mut self, l: &mut syn::Lifetime) {
            if l.ident != "static" {
                *l = syn::Lifetime::new("'a", l.span());
            }
        }
        fn visit_type_reference_mut(&mut self, r: &mut syn::TypeReference) {
            if r.lifetime.is_none() {
                r.lifetime = Some(syn::Lifetime::new("'a", Span::call_site()));
            }
            syn::visit_mut::visit_type_reference_mut(self, r);
        }
    }
    let mut ty = item.clone();
    Name.visit_type_mut(&mut ty);
    ty
}

/// The `Stream` method that runs a prefix or suffix step: under `_each`
/// the one whose steps get a probe (`Stream::chunk_each`).
fn chunk_fn(each: bool) -> syn::Ident {
    let span = Span::mixed_site();
    if each {
        format_ident!("chunk_each", span = span)
    } else {
        format_ident!("chunk", span = span)
    }
}

/// For `_each`: after a prefix or suffix step, the `Break` `each` returned
/// on what the step emitted, which ends the parse there (ADR 28). Empty
/// otherwise.
fn chunk_stopped(each: bool) -> TokenStream {
    if !each {
        return TokenStream::new();
    }
    let span = Span::mixed_site();
    quote_spanned! {span=>
        if let ::core::option::Option::Some(__b) = __broken.take() {
            return ::core::result::Result::Ok(::core::ops::ControlFlow::Break(__b));
        }
    }
}

/// The type of the items with every lifetime left to inference (`'_`): the
/// sink of an action between steps, whose emits view nothing of a window
/// and so may be held with any lifetime the items take (ADR 28).
fn elided_type(item: &syn::Type) -> syn::Type {
    use syn::visit_mut::VisitMut;
    struct Elide;
    impl VisitMut for Elide {
        fn visit_lifetime_mut(&mut self, l: &mut syn::Lifetime) {
            *l = syn::Lifetime::new("'_", l.span());
        }
    }
    let mut ty = item.clone();
    Elide.visit_type_mut(&mut ty);
    ty
}
