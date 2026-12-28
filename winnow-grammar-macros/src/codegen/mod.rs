pub mod edge;
pub mod expr;
pub mod fields;
pub mod fixed;
pub mod rule;
pub mod stream;
pub mod variants;

use proc_macro2::{Span, TokenStream};
use quote::{format_ident, quote, quote_spanned};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use winnow_grammar_model::ParsedGrammar;
use winnow_grammar_model::frame::Frames;
use winnow_grammar_model::model::{GrammarDefinition, InputKind, ModelPattern};
use winnow_grammar_model::stream::{StreamPath, Streams};

/// Is the rule a template that is not generated as a function of its own but
/// inlined at every call site?
///
/// It is, as soon as it has a *parser* parameter - in either of the two
/// notations:
///
/// * `list<T>(item: Rule<T>)` - the parameter is declared as a rule and its
///   result type bound to `T`;
/// * `list<T>(item)` - without a type. `T` is then inferred from the argument
///   (see `Codegen::infer_type`).
///
/// Previously only the first form counted as a template. The second went down
/// the path for runtime parameters, whose inner function names the parameter
/// `item_wrapper` while the body says `item` - hence ``cannot find value `item` ``.
/// Whether the rule asks for the entries that take a limit on how deep the
/// input nests: `#[depth]`.
pub(crate) fn has_depth(rule: &winnow_grammar_model::model::Rule) -> bool {
    rule.attrs.iter().any(|a| a.path().is_ident("depth"))
}

/// The error types the passes of an entry instantiate the rules with, and
/// what each attempt does first.
pub(crate) struct Passes {
    /// The fast pass (`EmptyError`).
    pub fast: TokenStream,
    /// The fast pass of the tracked copy (`rt::stream::EdgeEmpty`).
    pub edge: TokenStream,
    /// The diagnosing pass (`ParseError`).
    pub slow: TokenStream,
    /// Nothing, or `rt::depth::restart` where levels are counted.
    pub restart: TokenStream,
}

/// How an entry takes its limit on how deep the input nests.
pub(crate) struct Limit {
    /// Sets it in the entry's `context`.
    pub limit: TokenStream,
    /// The entry's parameter, after its `context`.
    pub limit_param: TokenStream,
    /// The same handed on.
    pub limit_arg: TokenStream,
}

pub(crate) fn is_template(rule: &winnow_grammar_model::model::Rule) -> bool {
    rule.params.iter().any(|p| match &p.ty {
        None => true,
        Some(syn::Type::Path(type_path)) => type_path
            .path
            .segments
            .last()
            .is_some_and(|seg| seg.ident == "Rule"),
        Some(_) => false,
    })
}

/// Whether the grammar's `WS` is a rule of one alternative that matches the
/// empty string and has nothing to do: `WS = empty`, `rule WS = "" -> { }`.
/// A grammar written so says it has no trivia between its tokens.
fn empty_ws(grammar: &GrammarDefinition) -> bool {
    let Some(ws) = grammar.rules.iter().find(|r| r.name == "WS") else {
        return false;
    };
    if !ws.params.is_empty() || ws.variants.len() != 1 {
        return false;
    }
    let v = &ws.variants[0];
    let matches_nothing = match v.pattern.as_slice() {
        [] => true,
        [
            ModelPattern::Lit {
                binding: None,
                lit: syn::Lit::Str(s),
            },
        ] => s.value().is_empty(),
        [
            ModelPattern::RuleCall {
                binding: None,
                rule_path,
                generics,
                args,
            },
        ] => {
            args.is_empty()
                && generics.is_empty()
                && rule_path.leading_colon.is_none()
                && rule_path.segments.len() == 1
                && rule_path.segments[0].ident == "empty"
                && !grammar.rules.iter().any(|r| r.name == "empty")
        }
        _ => false,
    };
    matches_nothing && does_nothing(&v.action) && !v.with_span && v.label.is_none()
}

/// Whether an action does nothing: none written, `{ }`, `()`, or a block
/// of no statements but `()`. Read as Rust, not as text, so that spacing or
/// a comment changes nothing - and anything else, a call included, counts
/// as doing something.
fn does_nothing(action: &TokenStream) -> bool {
    if action.is_empty() {
        return true;
    }
    let unit = |e: &syn::Expr| matches!(e, syn::Expr::Tuple(t) if t.elems.is_empty());
    match syn::parse2::<syn::Expr>(action.clone()) {
        Ok(syn::Expr::Block(b)) if b.label.is_none() => match b.block.stmts.as_slice() {
            [] => true,
            [syn::Stmt::Expr(e, None)] => unit(e),
            _ => false,
        },
        Ok(e) => unit(&e),
        Err(_) => false,
    }
}

pub fn generate_rust(parsed: ParsedGrammar) -> syn::Result<TokenStream> {
    // Validation ran the frame check once and hands its result over; the
    // generator does not run it again.
    let ParsedGrammar {
        grammar,
        frames,
        streams,
        ..
    } = parsed;
    let mut codegen = Codegen::new(&grammar, frames, streams);
    codegen.generate()
}

pub struct Codegen<'a> {
    grammar: &'a GrammarDefinition,
    pub user_rules: HashSet<String>,
    pub input_ident: syn::Ident,
    /// What `frame::check` established: frame rules and their boundaries,
    /// which rules are a `par_fold` over which frame, and what `frame_end`
    /// stands for in each rule a frame reaches.
    pub frames: Frames,
    /// What `frame_end` stands for in the rule being generated - set by
    /// `generate_rule`, read where a `frame_end` is met. It resolves a name
    /// the grammar wrote; it never changes a pattern the grammar did not.
    pub current_boundary: RefCell<Option<String>>,
    /// Rules that match nothing but literals - a terminator may be one, and
    /// then it is scanned for like the literal it is. The frame check reads
    /// the same map, so the two cannot disagree about what a terminator is.
    pub literal_rules: HashMap<String, Vec<String>>,
    /// The rules every match of which consumes input
    /// (`analysis::consuming_rules`): a fold over one needs no zero-progress
    /// guard (`rt::fold_recording`'s `may_be_empty`).
    pub consuming_rules: std::collections::HashSet<String>,
    /// The rules whose cuts say that they are a `=>`'s ([`Codegen::cut`]).
    pub noted_rules: std::collections::HashSet<String>,
    /// The bytes each alternative can begin with, where that is known - the
    /// fast pass's guard on a rule's alternatives (`rt::first_byte`).
    pub first_bytes: winnow_grammar_model::first_bytes::FirstBytes<'a>,
    /// Numbers the cut scopes of one grammar, for their depth bindings.
    pub cut_counter: std::cell::Cell<usize>,
    /// `#[stream]` rules and their paths (ADR 27 §3).
    pub streams: Streams,
    /// Whether the parsers being generated now are wrapped in `rt::edge`.
    /// In a grammar with a `#[stream]` rule it is set while the tracked
    /// copies are generated and clear for the plain ones (`dual`); where
    /// `WINNOW_GRAMMAR_EDGES` is set when the macro expands it is set for
    /// the one copy there is - which is how the whole test suite is run once
    /// with the wrapping on, to show that it changes no result.
    pub streaming: std::cell::Cell<bool>,
    /// Set while the inner pattern of `?`, `*`, `+` or a bounded repetition
    /// is generated: the repetition is not exact itself, so its own
    /// `rt::edge` notes a success that ends near the end of the input, and
    /// `rt::edge_exact` inside it would note nothing more (`Codegen::edge`).
    pub inexact: std::cell::Cell<bool>,
    /// Set while a stream's step functions are generated a second time from
    /// the plain copy, under `…_plain` names: the steps a stream runs when
    /// its input is all there (`Pass::last`), where noting the end of the
    /// window would change nothing (#2420 of Nikaia).
    pub plain_steps: std::cell::Cell<bool>,
    /// Set while the body of a slice entry (`parse_<rule>_slice`) is
    /// generated: its steps call the `…_plain` step functions under
    /// `Pass::last`. Only there - the reader's steps never do, so that the
    /// plain rules get no second caller where no slice entry is used.
    pub plain_calls: std::cell::Cell<bool>,
    /// With `plain_calls`: the fold's item step calls its `…_plain` copy
    /// too. Only in a slice entry: in the reader the plain item rule would
    /// get a second caller, and the fold in memory would no longer take it
    /// in. A prefix or suffix calls its plain copy in the reader as well.
    pub plain_items: std::cell::Cell<bool>,
    /// Set while the body of a `parse_<rule>_*_each` is generated: its
    /// prefix and suffix steps parse with a sink for what their actions
    /// emit and hand it to `each` (ADR 28).
    pub each_body: std::cell::Cell<bool>,
    /// Set, with `each_body`, while the body of a
    /// `parse_<rule>_reader_each_held` is generated: its steps hand `each` a
    /// `Hold` beside every item (ADR 29).
    pub held_body: std::cell::Cell<bool>,
    /// Set, with `each_body`, while the body of an `_each` entry of a
    /// stream that shelves is generated (ADR 30): its steps hand their
    /// shelf to the context their actions shelve through.
    pub shelf_body: std::cell::Cell<bool>,
    /// Set while the body of a `parse_<rule>_reader_async` or
    /// `parse_<rule>_reader_each_async` is generated: every step is called
    /// again after the read it stopped for is awaited (`Stream::refill`).
    pub async_body: std::cell::Cell<bool>,
    /// Set while the entries that take a limit on how deep the input nests
    /// are generated (`parse_<rule>_…_depth` of a `#[depth]` rule): their
    /// passes run the rules over [`Nested`](::winnow_grammar::Nested) errors.
    pub limited: std::cell::Cell<bool>,
    /// The rules that count a level each time they are entered, in a grammar
    /// with a `#[depth]` rule (`frame::nesting_rules`); none in any other,
    /// whose rules are generated without a count.
    pub nesting_rules: HashSet<String>,
    /// The rule whose code is being generated, for the items its context
    /// takes ([`Self::emits_bound`]): set by `generate_rule`, and to `WS`
    /// for the grammar's whitespace parser.
    pub current_rule: RefCell<String>,
    /// Per rule, the item types of the `#[stream(each)]` rules that reach
    /// it, where it reaches an action that emits (ADR 28); worked out once.
    pub emit_bounds: std::cell::OnceCell<HashMap<String, Vec<syn::Type>>>,
    /// The rules that reach an action naming `shelve`, themselves
    /// included (ADR 30): their context is bound by `Shelves<'a>`, and a
    /// stream whose root is among them shelves on its steps' shelves.
    /// Worked out once; empty in a grammar without a `#[stream]` rule.
    pub shelve_rules: std::cell::OnceCell<std::collections::HashSet<String>>,
    /// Whether every rule's parser is generated twice (ADR 27 §3, *Per-mode
    /// copies*): untracked for the plain entry points, and tracked under
    /// `__edge_…` names for the stream readers and everything they reach.
    /// In a grammar with a `#[stream]` rule, unless `WINNOW_GRAMMAR_EDGES`
    /// asks for one tracked copy of everything.
    pub dual: bool,
    /// Whether every rule is generic over its context (`__WgC`, a `Ctx`;
    /// [`Self::ctx_ty`]): in a grammar with a `#[stream]` rule, whose steps
    /// a stream lends its context to. Not the same as [`Self::dual`]:
    /// `WINNOW_GRAMMAR_EDGES` makes one copy of such a grammar, still
    /// generic, as its stream steps are.
    pub generic_ctx: bool,
    /// The rules the tracked copy of a `dual` grammar holds: the stream
    /// rules, what they reach, and the grammar's own `WS`. A rule no stream
    /// reaches is only ever parsed in memory and gets no tracked copy.
    pub tracked_rules: std::collections::HashSet<String>,
    /// How far past where it stops, or where it began when it fails, any
    /// parser of this grammar looks - `rt::edge`'s `k`.
    pub edge_k: usize,
    /// Whether an item of a stream may record a failure past its end, and
    /// the parsers note how far failures reach (`edge::reaches`).
    pub reach: bool,
    /// The grammar's own `WS` matches nothing and does nothing
    /// (`empty_ws`): then no skip is generated anywhere. Skipping nothing
    /// leaves the input where it was and records no trivia that a later
    /// `_span` would have to step over, so leaving the call out changes no
    /// parse - only what it costs.
    pub ws_empty: bool,
    /// The rules whose tracked copy checks only failures
    /// (`edge::covered_rules`, ADR 27 §3, *Covered rules*).
    pub covered_rules: std::collections::HashSet<String>,
    /// Whether the parser being written stands in a covered rule's body,
    /// where `edge` checks only failures.
    pub covering: std::cell::Cell<bool>,
}

impl Codegen<'_> {
    /// The extra bound `state T;` puts on a rule's state parameter, empty for
    /// a grammar that declares none. A bound rather than a substitution, so
    /// rules stay generic and one state can serve two grammars - ADR 20.
    pub fn state_bound(&self) -> TokenStream {
        let state = match &self.grammar.state {
            Some(ty) => quote! { + ::winnow_grammar::StateOf<#ty> },
            None => quote! {},
        };
        // `interner I;` rides on the same `__WgS`, for the same reason - ADR 22.
        let interner = match &self.grammar.interner {
            Some(ty) => quote! { + ::winnow_grammar::InternerOf<#ty> },
            None => quote! {},
        };
        quote! { #state #interner }
    }

    /// The collection a bound repetition collects into, written without its
    /// element type: `collect L;`'s `L`, or `::std::vec::Vec`. By its full
    /// path, so that a crate with a `Vec` of its own in scope - `use super::*`
    /// brings it into the grammar's module - does not change what it means.
    pub fn collection(&self) -> TokenStream {
        match &self.grammar.collect {
            Some(path) => quote! { #path },
            None => quote! { ::std::vec::Vec },
        }
    }

    /// The whitespace skip the parsers being generated call: `WS`, or its
    /// tracked copy `__edge_WS` while the tracked copies are generated.
    pub fn ws(&self) -> syn::Ident {
        if self.edge_copy() {
            format_ident!("__edge_WS", span = Span::call_site())
        } else {
            format_ident!("WS", span = Span::call_site())
        }
    }

    /// A stream step function's name: `…_plain` for the copy from the
    /// plain rules (`plain_steps`).
    pub fn step_name(&self, base: String) -> syn::Ident {
        if self.plain_steps.get() {
            format_ident!("{}_plain", base, span = Span::mixed_site())
        } else {
            format_ident!("{}", base, span = Span::mixed_site())
        }
    }

    /// `f` with `plain_calls` set, where the grammar has a plain copy, and
    /// `plain_items` as `items` says.
    pub fn with_plain_calls<T>(&self, items: bool, f: impl FnOnce() -> T) -> T {
        let before = (
            self.plain_calls.replace(self.dual),
            self.plain_items.replace(self.dual && items),
        );
        let r = f();
        self.plain_calls.set(before.0);
        self.plain_items.set(before.1);
        r
    }

    /// Whether the tracked copy of a `dual` grammar is being generated.
    pub fn edge_copy(&self) -> bool {
        self.dual && self.streaming.get()
    }

    /// The name of a rule's inner parser: `parse_<rule>_inner`, or
    /// `__edge_parse_<rule>_inner` for the tracked copy.
    pub fn inner_name(&self, rule: &str, tracked: bool) -> syn::Ident {
        let span = Span::mixed_site();
        if tracked && self.dual {
            format_ident!("__edge_parse_{}_inner", rule, span = span)
        } else {
            format_ident!("parse_{}_inner", rule, span = span)
        }
    }

    /// Whether the grammar declares `input bytes;` - ADR 25.
    pub fn is_bytes(&self) -> bool {
        self.grammar.input == InputKind::Bytes
    }

    /// The input every rule of this grammar reads: `ParseInput`, or
    /// `ParseBytes` under `input bytes;`. In a grammar with a `#[stream]`
    /// rule, over the rule's context parameter `__WgC` (see [`Self::ctx_ty`]).
    pub fn input_ty(&self) -> TokenStream {
        let ctx = self.ctx_ty();
        if self.is_bytes() {
            quote! { ::winnow_grammar::ParseBytesOf<'a, #ctx> }
        } else {
            quote! { ::winnow_grammar::ParseInputOf<'a, #ctx> }
        }
    }

    /// The input of a rule that holds its context, whatever the grammar:
    /// what a `par_fold` piece reads, with the context `new_context` made.
    pub fn held_input_ty(&self) -> TokenStream {
        if self.is_bytes() {
            quote! { ::winnow_grammar::ParseBytes<'a, __WgS> }
        } else {
            quote! { ::winnow_grammar::ParseInput<'a, __WgS> }
        }
    }

    /// The context type of a rule's input. A grammar with a `#[stream]` rule
    /// is generic over it (`__WgC`, a `Ctx`): the parse in memory holds its
    /// context, a stream lends its own to each step instead of moving it in
    /// and out. Any other grammar holds it, `ParseContext<__WgS>`, so that
    /// its extern rules keep taking a `ParseInput`.
    pub fn ctx_ty(&self) -> TokenStream {
        if self.generic_ctx {
            quote! { __WgC }
        } else {
            quote! { ::winnow_grammar::ParseContext<__WgS> }
        }
    }

    /// A rule's generic parameter for its state and context, with `bound`
    /// (the grammar's [`Self::state_bound`], or nothing) on the user state.
    pub fn ctx_param(&self, bound: &TokenStream) -> TokenStream {
        if self.generic_ctx {
            let emits = self.emits_bound();
            let rule = self.current_rule.borrow().clone();
            let shelves = self.shelves_bound(&rule);
            quote! { __WgC: ::winnow_grammar::Ctx<State: ::std::fmt::Debug + Clone #bound> #emits #shelves }
        } else {
            quote! { __WgS: ::std::fmt::Debug + Clone #bound }
        }
    }

    /// What the context of each rule takes from `_state.emit(…)` (ADR 28):
    /// the item types of the `#[stream(each)]` rules that reach it, each
    /// once, where the rule reaches an action that names `emit` - the rules
    /// in between pass their context on to it. A rule no emit lies below
    /// takes nothing, so a rule two `each` rules of different item types
    /// share (the whitespace, a token) binds no type it cannot take.
    fn emit_bounds(&self) -> &HashMap<String, Vec<syn::Type>> {
        self.emit_bounds.get_or_init(|| {
            use winnow_grammar_model::frame::reached_rules;
            let mut bounds: HashMap<String, Vec<(String, syn::Type)>> = HashMap::new();
            if !self.generic_ctx {
                return HashMap::new();
            }
            let emitting: std::collections::HashSet<String> = self
                .grammar
                .rules
                .iter()
                .filter(|r| r.variants.iter().any(|v| names(&v.action, "emit")))
                .map(|r| r.name.to_string())
                .collect();
            if emitting.is_empty() {
                return HashMap::new();
            }
            let reaches_emit = |rule: &str| {
                emitting.contains(rule)
                    || reached_rules(self.grammar, [rule])
                        .iter()
                        .any(|r| emitting.contains(r))
            };
            let mut below: HashMap<String, bool> = HashMap::new();
            let mut paths: Vec<(&String, &StreamPath)> =
                self.streams.paths.iter().filter(|(_, p)| p.each).collect();
            paths.sort_by(|a, b| a.0.cmp(b.0));
            for (root, path) in paths {
                let ty = self.stream_item_type(path);
                let key = quote!(#ty).to_string();
                for rule in reached_rules(self.grammar, [root.as_str()])
                    .into_iter()
                    .chain(std::iter::once(root.clone()))
                {
                    let emits = *below
                        .entry(rule.clone())
                        .or_insert_with(|| reaches_emit(&rule));
                    let list = bounds.entry(rule).or_default();
                    if emits && !list.iter().any(|(k, _)| *k == key) {
                        list.push((key.clone(), ty.clone()));
                    }
                }
            }
            bounds
                .into_iter()
                .map(|(r, l)| (r, l.into_iter().map(|(_, t)| t).collect()))
                .collect()
        })
    }

    /// The items the context of `rule` takes from `_state.emit(…)`.
    pub fn rule_emit_items(&self, rule: &str) -> &[syn::Type] {
        self.emit_bounds().get(rule).map_or(&[], Vec::as_slice)
    }

    /// The bound a rule's context parameter `__WgC` gets: it takes the items
    /// of the `each` rules that reach it from an action's `_state.emit(…)`
    /// (`Emits`, ADR 28), for the rule being generated. Empty where no emit
    /// lies below the rule.
    pub fn emits_bound(&self) -> TokenStream {
        let rule = self.current_rule.borrow().clone();
        let items = self.rule_emit_items(&rule);
        quote! { #(+ ::winnow_grammar::Emits<#items>)* }
    }

    /// The bound of a step function of a stream's path: the path's items,
    /// where it is an `each` rule's and an emit lies below it, and
    /// `Shelves<'a>` where a `shelve` does.
    pub fn path_emits_bound(&self, path: &StreamPath) -> TokenStream {
        let root = &path.levels[0].rule;
        let items = self.rule_emit_items(root);
        let shelves = self.shelves_bound(root);
        quote! { #(+ ::winnow_grammar::Emits<#items>)* #shelves }
    }

    /// The rules that reach an action naming `shelve`, themselves included
    /// (ADR 30). Empty in a grammar without a `#[stream]` rule, whose
    /// `_state` is the `ParseContext` itself and keeps nothing.
    fn shelve_rules(&self) -> &std::collections::HashSet<String> {
        self.shelve_rules.get_or_init(|| {
            use winnow_grammar_model::frame::reached_rules;
            if !self.generic_ctx {
                return std::collections::HashSet::new();
            }
            let shelving: std::collections::HashSet<String> = self
                .grammar
                .rules
                .iter()
                .filter(|r| r.variants.iter().any(|v| names(&v.action, "shelve")))
                .map(|r| r.name.to_string())
                .collect();
            if shelving.is_empty() {
                return shelving;
            }
            self.grammar
                .rules
                .iter()
                .map(|r| r.name.to_string())
                .chain(std::iter::once("WS".to_string()))
                .filter(|rule| {
                    shelving.contains(rule)
                        || reached_rules(self.grammar, [rule.as_str()])
                            .iter()
                            .any(|r| shelving.contains(r))
                })
                .collect()
        })
    }

    /// Whether `rule` reaches an action that shelves (ADR 30): its context
    /// is bound by `Shelves<'a>`, and a stream rooted in it hands its
    /// steps' actions the shelf.
    pub fn shelves(&self, rule: &str) -> bool {
        self.shelve_rules().contains(rule)
    }

    /// `+ Shelves<'a>` where `rule` reaches an action that shelves; nothing
    /// otherwise.
    pub fn shelves_bound(&self, rule: &str) -> TokenStream {
        if self.shelves(rule) {
            quote! { + ::winnow_grammar::Shelves<'a> }
        } else {
            quote! {}
        }
    }

    /// The statement that binds an action's `_state`: where the rule's
    /// context takes items from an emit, or the rule shelves, an `Act` over
    /// the input's context, whose `emit` reaches the step's typed sink
    /// (ADR 28) and whose `shelve` the step's shelf (ADR 30); otherwise the
    /// `&mut ParseContext` itself.
    pub fn state_binding(&self, input: &TokenStream) -> TokenStream {
        let rule = self.current_rule.borrow().clone();
        if self.rule_emit_items(&rule).is_empty() && !self.shelves(&rule) {
            quote! { let _state = ::winnow_grammar::Ctx::cx_mut(&mut #input.state); }
        } else {
            quote! { let _state = &mut ::winnow_grammar::Act(&mut #input.state); }
        }
    }

    /// The bound on a rule's error type parameter `__WgEr`, for this grammar's
    /// input.
    pub fn rt_error(&self) -> TokenStream {
        let ctx = self.ctx_ty();
        if self.is_bytes() {
            quote! { ::winnow_grammar::rt::RtError<'a, #ctx, &'a [u8]> }
        } else {
            quote! { ::winnow_grammar::rt::RtError<'a, #ctx> }
        }
    }

    /// The error types of the entry being generated: the plain ones, or under
    /// `limited` the ones that count levels.
    pub(crate) fn passes(&self) -> Passes {
        let span = Span::mixed_site();
        let limited = self.limited.get();
        let of = |e: TokenStream| {
            if limited {
                quote_spanned! {span=> ::winnow_grammar::Nested<#e> }
            } else {
                e
            }
        };
        Passes {
            fast: of(quote_spanned! {span=> ::winnow::error::EmptyError }),
            edge: of(quote_spanned! {span=> ::winnow_grammar::rt::stream::EdgeEmpty }),
            slow: of(quote_spanned! {span=> ::winnow_grammar::ParseError }),
            restart: if limited {
                quote_spanned! {span=> ::winnow_grammar::rt::depth::restart(input); }
            } else {
                quote! {}
            },
        }
    }

    /// `name`, or under `limited` the entry's name beside it.
    pub(crate) fn entry_name(&self, name: String) -> syn::Ident {
        let suffix = if self.limited.get() { "_depth" } else { "" };
        syn::Ident::new(&format!("{name}{suffix}"), Span::mixed_site())
    }

    /// The limit of the entry being generated; nothing unless `limited`.
    pub(crate) fn limit(&self) -> Limit {
        if !self.limited.get() {
            return Limit {
                limit: quote! {},
                limit_param: quote! {},
                limit_arg: quote! {},
            };
        }
        let span = Span::mixed_site();
        Limit {
            limit: quote_spanned! {span=> ::winnow_grammar::rt::depth::limit(context, __wg_depth); },
            limit_param: quote_spanned! {span=> __wg_depth: usize, },
            limit_arg: quote_spanned! {span=> __wg_depth, },
        }
    }

    /// Generates with `limited` set.
    pub(crate) fn with_limit<T>(&self, f: impl FnOnce() -> T) -> T {
        self.limited.set(true);
        let r = f();
        self.limited.set(false);
        r
    }

    /// Where the runtime helpers that yield what they matched live:
    /// `rt` for text, `rt::bytes` for a byte grammar. The helpers that only
    /// step and record are shared and stay `rt::…`.
    pub fn rts(&self) -> TokenStream {
        if self.is_bytes() {
            quote! { ::winnow_grammar::rt::bytes }
        } else {
            quote! { ::winnow_grammar::rt }
        }
    }
}

impl<'a> Codegen<'a> {
    pub fn new(grammar: &'a GrammarDefinition, frames: Frames, streams: Streams) -> Self {
        let user_rules = grammar.rules.iter().map(|r| r.name.to_string()).collect();
        let all_edges = std::env::var_os("WINNOW_GRAMMAR_EDGES").is_some();
        let generic_ctx = streams.any();
        let dual = generic_ctx && !all_edges;
        let tracked_rules = if dual {
            let roots = streams
                .paths
                .keys()
                .map(String::as_str)
                .chain(grammar.rules.iter().any(|r| r.name == "WS").then_some("WS"));
            winnow_grammar_model::frame::reached_rules(grammar, roots)
        } else {
            std::collections::HashSet::new()
        };
        let reach = edge::reaches(grammar, &streams);
        let covered_rules = if dual {
            edge::covered_rules(grammar, &tracked_rules, &streams)
        } else if all_edges && streams.any() {
            let all = grammar.rules.iter().map(|r| r.name.to_string()).collect();
            edge::covered_rules(grammar, &all, &streams)
        } else {
            std::collections::HashSet::new()
        };
        Self {
            streams,
            streaming: std::cell::Cell::new(all_edges),
            inexact: std::cell::Cell::new(false),
            plain_steps: std::cell::Cell::new(false),
            plain_calls: std::cell::Cell::new(false),
            plain_items: std::cell::Cell::new(false),
            each_body: std::cell::Cell::new(false),
            held_body: std::cell::Cell::new(false),
            shelf_body: std::cell::Cell::new(false),
            async_body: std::cell::Cell::new(false),
            limited: std::cell::Cell::new(false),
            nesting_rules: if grammar.rules.iter().any(has_depth) {
                winnow_grammar_model::frame::nesting_rules(grammar)
            } else {
                HashSet::new()
            },
            current_rule: RefCell::new(String::new()),
            emit_bounds: std::cell::OnceCell::new(),
            shelve_rules: std::cell::OnceCell::new(),
            dual,
            generic_ctx,
            tracked_rules,
            edge_k: edge::lookahead(grammar),
            reach,
            ws_empty: empty_ws(grammar),
            covered_rules,
            covering: std::cell::Cell::new(false),
            grammar,
            user_rules,
            input_ident: format_ident!("input", span = Span::call_site()),
            frames,
            current_boundary: RefCell::new(None),
            literal_rules: winnow_grammar_model::analysis::literal_rules(grammar),
            consuming_rules: winnow_grammar_model::analysis::consuming_rules(grammar),
            noted_rules: winnow_grammar_model::recover::noted_rules(grammar),
            first_bytes: winnow_grammar_model::first_bytes::FirstBytes::new(grammar),
            cut_counter: std::cell::Cell::new(0),
        }
    }

    /// The plain copy of every rule - the only one, unless the grammar has a
    /// `#[stream]` rule - and then the tracked one of each rule a stream
    /// reaches (`dual`, `tracked_rules`, ADR 27 §3, *Per-mode copies*).
    fn generate_rules(&self) -> (Vec<TokenStream>, Vec<TokenStream>) {
        let rules: Vec<TokenStream> = self
            .grammar
            .rules
            .iter()
            .map(|r| self.generate_covered(r))
            .collect();
        let tracked: Vec<TokenStream> = if self.dual {
            self.streaming.set(true);
            let tracked = self
                .grammar
                .rules
                .iter()
                .filter(|r| self.tracked_rules.contains(&r.name.to_string()))
                .map(|r| self.generate_covered(r))
                .collect();
            self.streaming.set(false);
            tracked
        } else {
            Vec::new()
        };
        (rules, tracked)
    }

    /// `rule`, with only its failures checked where it is a covered rule.
    fn generate_covered(&self, rule: &winnow_grammar_model::model::Rule) -> TokenStream {
        let covered = self.covered_rules.contains(&rule.name.to_string());
        self.with_covering(covered, || self.generate_rule(rule))
    }

    /// The whitespace skip `WS` the generated parsers call between tokens:
    /// the user's `WS` rule, or the default scan. In a grammar generated
    /// twice (`dual`) also `__edge_WS`, the one the tracked copy calls.
    fn generate_ws(&self) -> TokenStream {
        let span = Span::mixed_site();
        let input = &self.input_ident;
        let has_user_ws = self.user_rules.contains("WS");
        let input_ty = self.input_ty();
        let rt_error = self.rt_error();
        let rts = self.rts();
        let wgc = self.ctx_ty();
        *self.current_rule.borrow_mut() = "WS".to_string();
        let ws_param = self.ctx_param(&quote! {});

        let class = quote_spanned! {span=>
            #rts::class::<#wgc, __WgEr>(::winnow_grammar::ascii::AsciiClass::MULTISPACE, 0)
        };
        let default_ws = self.edge(class.clone(), None);

        // If user defined WS, we alias WS to parse_WS_inner so that internal usage (and wrappers) call the inner parser directly.
        let ws_parser = if has_user_ws {
            quote_spanned! {span=>
                #[allow(unused_imports)]
                use parse_WS_inner as WS;
            }
        } else {
            quote_spanned! {span=>
                // Whitespace handling (similar to syn)
                #[allow(dead_code)]
                fn WS<'a, #ws_param, __WgEr: #rt_error>(
                    #input: &mut #input_ty,
                ) -> ::winnow::Result<(), ::winnow::error::ErrMode<__WgEr>> {
                    use ::winnow::Parser;
                    // The default whitespace skip runs between every two
                    // tokens, so it is the hottest scan in a generated parser
                    // - and a word at a time (`src/ascii.rs`), not a
                    // character at a time.
                    #default_ws
                    .parse_next(#input)
                    .map(|_| ())
                }
            }
        };
        if self.dual {
            let edge_ws = format_ident!("__edge_WS", span = Span::call_site());
            let edge_ws = if has_user_ws {
                let inner = self.inner_name("WS", true);
                quote_spanned! {span=>
                    #[allow(unused_imports)]
                    use #inner as #edge_ws;
                }
            } else {
                self.streaming.set(true);
                let tracked_ws = self.edge(class, None);
                self.streaming.set(false);
                quote_spanned! {span=>
                    #[allow(dead_code, non_snake_case)]
                    fn #edge_ws<'a, #ws_param, __WgEr: #rt_error>(
                        #input: &mut #input_ty,
                    ) -> ::winnow::Result<(), ::winnow::error::ErrMode<__WgEr>> {
                        use ::winnow::Parser;
                        #tracked_ws
                        .parse_next(#input)
                        .map(|_| ())
                    }
                }
            };
            quote! { #ws_parser #edge_ws }
        } else {
            ws_parser
        }
    }

    pub fn generate(&mut self) -> syn::Result<TokenStream> {
        let grammar_name = &self.grammar.name;
        let span = Span::mixed_site();
        let use_statements = &self.grammar.uses;

        let (rules, tracked) = self.generate_rules();

        let use_super = quote_spanned! {Span::call_site()=> use super::*; };

        // `state T;`: a grammar-local extension trait, so that an action
        // writes `_state.user()` and gets a `&mut T` with no turbofish and no
        // second live borrow of the context - ADR 20.
        let interner_accessor = match &self.grammar.interner {
            Some(ty) => quote_spanned! {Span::call_site()=>
                trait __DeclaredInterner { fn declared_interner(&mut self) -> &mut #ty; }
                impl<__WgS: ::winnow_grammar::InternerOf<#ty>> __DeclaredInterner
                    for ::winnow_grammar::ParseContext<__WgS>
                {
                    #[inline]
                    fn declared_interner(&mut self) -> &mut #ty {
                        ::winnow_grammar::InternerOf::<#ty>::interner(&mut self.user_state)
                    }
                }
            },
            None => quote! {},
        };

        let state_accessor = match &self.grammar.state {
            Some(ty) => quote_spanned! {Span::call_site()=>
                trait __UserState { fn user(&mut self) -> &mut #ty; }
                impl<__WgS: ::winnow_grammar::StateOf<#ty>> __UserState
                    for ::winnow_grammar::ParseContext<__WgS>
                {
                    #[inline]
                    fn user(&mut self) -> &mut #ty {
                        ::winnow_grammar::StateOf::state(&mut self.user_state)
                    }
                }
            },
            None => quote! {},
        };

        let ws_parser = self.generate_ws();

        Ok(quote_spanned! {span=>
            #[allow(non_snake_case)]
            pub mod #grammar_name {
                #![allow(unused_imports)]
                #![allow(dead_code)]

                // Import types from parent module (e.g. AST structs)
                #use_super

                // User-defined use statements
                #(#use_statements)*

                #state_accessor
                #interner_accessor

                use ::winnow::prelude::*;
                use ::winnow::token::literal;
                use ::winnow::combinator::{alt, repeat, opt, delimited, preceded};

                #ws_parser

                #(#rules)*
                #(#tracked)*
            }
        })
    }
}

/// Whether an action's tokens name `word`, at any depth: `emit`, the rule
/// may emit (ADR 28); `shelve`, it may shelve (ADR 30). A word in a string
/// literal is a literal, not a name.
fn names(action: &TokenStream, word: &str) -> bool {
    action.clone().into_iter().any(|t| match t {
        proc_macro2::TokenTree::Ident(i) => i == word,
        proc_macro2::TokenTree::Group(g) => names(&g.stream(), word),
        _ => false,
    })
}

#[cfg(test)]
mod tests {
    use super::Codegen;
    use quote::quote;
    use winnow_grammar_model::parse_grammar;

    /// The rules of `rules` that get a tracked copy (ADR 27 §3, *Per-mode
    /// copies*), sorted; `None` where the grammar is not generated twice.
    fn tracked(rules: proc_macro2::TokenStream) -> Option<Vec<String>> {
        let parsed = parse_grammar::<crate::WinnowBackend>(quote! {
            grammar G { #rules }
        })
        .unwrap();
        let cg = Codegen::new(&parsed.grammar, parsed.frames, parsed.streams);
        if !cg.dual {
            return None;
        }
        let mut names: Vec<String> = cg.tracked_rules.iter().cloned().collect();
        names.sort();
        Some(names)
    }

    #[test]
    fn only_what_a_stream_reaches_gets_a_tracked_copy() {
        // `WINNOW_GRAMMAR_EDGES` asks for one tracked copy of everything.
        if std::env::var_os("WINNOW_GRAMMAR_EDGES").is_some() {
            return;
        }
        let rules = quote! {
            #[stream]
            pub list -> i64 = "[" s:fold(num, || 0i64, |a: i64, n: i64| a + n) "]" -> { s }
            num -> i64 = n:i64 ","? peek(digit)? -> { n }
            pub other -> i64 = "(" n:alone ")" -> { n }
            alone -> i64 = n:i64 -> { n }
        };
        assert_eq!(tracked(rules), Some(vec!["list".into(), "num".into()]));
    }

    #[test]
    fn the_grammar_s_own_ws_always_gets_one() {
        if std::env::var_os("WINNOW_GRAMMAR_EDGES").is_some() {
            return;
        }
        let rules = quote! {
            WS -> () = " "* -> { }
            #[stream]
            pub list -> i64 = s:fold(num, || 0i64, |a: i64, n: i64| a + n) -> { s }
            num -> i64 = n:i64 ";" -> { n }
        };
        assert_eq!(
            tracked(rules),
            Some(vec!["WS".into(), "list".into(), "num".into()])
        );
    }

    /// The Rust `rules` generate, as one string.
    fn generated(rules: proc_macro2::TokenStream) -> String {
        let parsed = parse_grammar::<crate::WinnowBackend>(quote! {
            grammar G { #rules }
        })
        .unwrap();
        super::generate_rust(parsed).unwrap().to_string()
    }

    #[test]
    fn an_each_item_takes_a_sink_only_where_an_action_emits() {
        // Nikaia #3469: every item set up an `Emitting` context and took a
        // sink from the spare, although nothing could fill it. The steps
        // around the fold (prefix, suffix) keep theirs: they run once a
        // stream, not once an item.
        let doc = |emit: proc_macro2::TokenStream| {
            generated(quote! {
                #[stream(each)]
                pub doc -> usize = "[" n:fold(entry, || 0usize, |n: usize, _e: &str| n + 1) "]" -> { n }
                entry -> &'a str = k:raw_ident ";" -> { #emit k }
            })
        };
        let wrapped = |code: &str| code.matches("stream :: emitting (").count();
        let quiet = doc(quote! {});
        let emits = doc(quote! { _state.emit(k); });
        assert!(quiet.contains("_reader_each"), "{quiet}");
        // Each entry's item step (plain, held, async…) drops its wrapper.
        assert!(wrapped(&emits) > wrapped(&quiet), "{quiet}");
    }

    #[test]
    fn a_captured_until_is_its_scan_without_a_second_cut() {
        // Nikaia #3550: `take` around the scan cut the input again with
        // winnow's checked `split_at`.
        let rules = quote! {
            input bytes;
            pub NAME -> &'a [u8] = s:bytes(until(";" | "\n")) ";" -> { s }
            pub TEXT -> &'a str = s:text(until(";" | "\n")) ";" -> { s }
        };
        let code = generated(rules);
        assert!(code.contains("scan_to_bytes"), "{code}");
        assert!(!code.contains("Parser :: take"), "{code}");
    }

    #[test]
    fn an_empty_ws_is_skipped_nowhere() {
        // Nikaia #4532: a grammar that says it has no trivia still called
        // `skip_trivia` between every two tokens, in a stream through its
        // tracked copy - six percent of a VCF parse that skips nothing.
        let grammar = |ws: proc_macro2::TokenStream| {
            generated(quote! {
                input bytes;
                #ws
                #[stream]
                pub lines -> usize = n:fold(line, || 0usize, |n: usize, _l: ()| n + 1) -> { n }
                line -> () = until("\t" | "\n") "\t" ( "a" | "b" ) until("\n") "\n" -> { }
                pub pair -> () = line line -> { }
                // Every other place a skip is generated: a repetition, a
                // count, a fold with a separator, delimiters, a cut, a
                // labelled rule, alternatives, left recursion.
                pub many -> usize = xs:"x"* n:count("y") "z"+ -> { xs.len() + n }
                pub listed -> usize = n:fold("a", || 0usize, |n: usize, _a: &[u8]| n + 1, sep = ",") -> { n }
                pub nested -> () = ( "a" "b" ) [ "c" ] { "d" } -> { }
                pub committed -> () = "a" => "b" "c" -> { }
                pub named -> () # "a name" = "a" "b" -> { }
                pub either -> () = "a" "b" -> { } | "c" "d" -> { }
                pub sum -> usize = s:sum "+" "1" -> { s + 1 } | "1" -> { 1 }
            })
        };
        for ws in [
            quote! { rule WS = "" -> { } },
            quote! { WS -> () = empty -> { } },
            quote! { WS = empty },
            quote! { WS -> () = "" -> { () } },
        ] {
            let code = grammar(ws.clone());
            assert!(!code.contains("skip_trivia"), "{ws}: {code}");
        }
        // A `WS` that matches something, or does something, is still called.
        for ws in [
            quote! { WS -> () = " "* -> { } },
            quote! { WS -> () = "" -> { count() } },
            quote! { WS -> () = "" -> { (); count() } },
            quote! { WS -> () = " " -> { } },
            quote! { WS -> () = "" -> { } | " " -> { } },
            quote! {},
        ] {
            let code = grammar(ws.clone());
            assert!(code.contains("skip_trivia"), "{ws}: {code}");
        }
    }

    #[test]
    fn a_grammar_without_a_stream_rule_is_generated_once() {
        assert_eq!(tracked(quote! { pub n -> i64 = n:i64 -> { n } }), None);
    }
}
