// Moved from macros/src/parser.rs
use proc_macro2::{Span, TokenStream};
use quote::{quote, ToTokens, TokenStreamExt};
use syn::parse::{Parse, ParseStream};
use syn::{token, Attribute, Generics, Ident, ItemUse, Lit, Path, Result, Token, Type};

mod rt {
    use syn::ext::IdentExt;
    use syn::parse::discouraged::Speculative;
    use syn::parse::ParseStream;
    use syn::Result;

    pub fn attempt<T>(
        input: ParseStream,
        parser: impl FnOnce(ParseStream) -> Result<T>,
    ) -> Result<Option<T>> {
        let fork = input.fork();
        match parser(&fork) {
            Ok(res) => {
                input.advance_to(&fork);
                Ok(Some(res))
            }
            Err(_) => Ok(None),
        }
    }

    pub fn parse_ident(input: ParseStream) -> Result<syn::Ident> {
        input.call(syn::Ident::parse_any)
    }
}

/// The values in scope where a pattern is being parsed (ADR 26 D1): the
/// typed parameters of the rule and the bindings written before it. A name
/// that is a value makes an argument or a repetition bound an expression.
///
/// Parsing has no context to thread through `syn`'s `Parse`, so the scope is
/// kept beside it, per thread, and set back after every sequence.
mod scope {
    use std::cell::RefCell;

    thread_local! {
        static VALUES: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    }

    /// The rule's own values: its typed parameters. Starts a fresh scope.
    pub fn enter_rule(params: &[super::RuleParameter]) {
        VALUES.with(|v| {
            let mut v = v.borrow_mut();
            v.clear();
            v.extend(
                params
                    .iter()
                    .filter(|p| p.ty.as_ref().is_some_and(|t| !super::is_rule_type(t)))
                    .map(|p| p.name.to_string()),
            );
        });
    }

    /// Where a sequence begins, to come back to after it.
    pub fn mark() -> usize {
        VALUES.with(|v| v.borrow().len())
    }

    pub fn reset(mark: usize) {
        VALUES.with(|v| v.borrow_mut().truncate(mark));
    }

    /// The bindings of an element just parsed, visible to what follows it.
    pub fn bind(pattern: &super::Pattern) {
        let mut names = Vec::new();
        pattern.collect_bindings(&mut names);
        VALUES.with(|v| v.borrow_mut().extend(names.iter().map(|n| n.to_string())));
    }

    pub fn contains(name: &str) -> bool {
        VALUES.with(|v| v.borrow().iter().any(|n| n == name))
    }
}

/// A named argument given to a typed parameter is a value, whatever else it
/// could be read as: `ITEM(c = Ctx::Block)` passes the enum, not a call of a
/// rule `Ctx::Block` (ADR 26 D2). Decided once every rule is known, by the
/// parameter it fills; one that mentions a value was decided while parsing.
fn resolve_value_arguments(rules: &mut [Rule], extern_rules: &[ExternRule]) -> Result<()> {
    use std::collections::HashMap;
    let mut typed: HashMap<String, Vec<bool>> = HashMap::new();
    let params = rules
        .iter()
        .map(|r| (r.name.to_string(), &r.params))
        .chain(extern_rules.iter().map(|r| (r.name.to_string(), &r.params)));
    for (name, params) in params {
        let is_value = params
            .iter()
            .map(|p| p.ty.as_ref().is_some_and(|t| !is_rule_type(t)))
            .collect();
        typed.insert(name, is_value);
    }

    fn walk(p: &mut Pattern, typed: &HashMap<String, Vec<bool>>) -> Result<()> {
        match p {
            Pattern::RuleCall {
                rule_path, args, ..
            } => {
                let callee = rule_path
                    .get_ident()
                    .and_then(|i| typed.get(&i.to_string()));
                for (i, arg) in args.iter_mut().enumerate() {
                    if let Argument::Named(name, pattern) = arg {
                        if callee.and_then(|c| c.get(i)) == Some(&true) {
                            let e: syn::Expr = syn::parse2(pattern.to_token_stream())?;
                            *arg = Argument::Value(Some(name.clone()), Box::new(e));
                            continue;
                        }
                    }
                    if let Argument::Positional(p) | Argument::Named(_, p) = arg {
                        walk(p, typed)?;
                    }
                }
            }
            Pattern::Group { alts, .. } => {
                for (seq, _, _) in alts {
                    for p in seq {
                        walk(p, typed)?;
                    }
                }
            }
            Pattern::Bracketed { patterns, .. }
            | Pattern::Braced { patterns, .. }
            | Pattern::Parenthesized { patterns, .. } => {
                for p in patterns {
                    walk(p, typed)?;
                }
            }
            Pattern::Optional(p, _)
            | Pattern::Repeat(p, _)
            | Pattern::Plus(p, _)
            | Pattern::SpanBinding(p, _, _)
            | Pattern::Peek(p, _, _)
            | Pattern::Not(p, _)
            | Pattern::LexicalScope(p, _)
            | Pattern::SpacedScope(p, _) => walk(p, typed)?,
            Pattern::Bounded { pattern, .. }
            | Pattern::Until { pattern, .. }
            | Pattern::Count { pattern, .. } => walk(pattern, typed)?,
            Pattern::Fold { pattern, sep, .. } => {
                walk(pattern, typed)?;
                if let Some(sep) = sep {
                    walk(sep, typed)?;
                }
            }
            Pattern::Recover { body, sync, .. } => {
                walk(body, typed)?;
                walk(sync, typed)?;
            }
            Pattern::Cut(_)
            | Pattern::Lit { .. }
            | Pattern::Fail { .. }
            | Pattern::Guard { .. } => {}
        }
        Ok(())
    }

    for rule in rules {
        for v in &mut rule.variants {
            for p in &mut v.pattern {
                walk(p, &typed)?;
            }
        }
    }
    Ok(())
}

/// Is `ty` `Rule<…>`, the type of a parser parameter?
pub fn is_rule_type(ty: &Type) -> bool {
    matches!(ty, Type::Path(p) if p.path.segments.last().is_some_and(|s| s.ident == "Rule"))
}

/// Does the stream, up to the next `,` at its own level, name a value in
/// scope as an operand? `n + m` and `(n - 1)` do; `byte{n}` and `inner(n)` do
/// not: those are patterns that use a value in their own bound or argument,
/// so neither a brace or bracket group nor the parentheses of a call are
/// looked into.
fn mentions_value(input: ParseStream) -> bool {
    use proc_macro2::{Delimiter, TokenTree};
    fn operand(t: &TokenTree, after_ident: bool) -> bool {
        match t {
            TokenTree::Ident(i) => scope::contains(&i.to_string()),
            TokenTree::Group(g) if g.delimiter() == Delimiter::Parenthesis && !after_ident => {
                let mut after = false;
                g.stream().into_iter().any(|t| {
                    let hit = operand(&t, after);
                    after = matches!(t, TokenTree::Ident(_));
                    hit
                })
            }
            _ => false,
        }
    }
    let mut cursor = input.cursor();
    let mut after_ident = false;
    while let Some((tt, next)) = cursor.token_tree() {
        if let TokenTree::Punct(p) = &tt {
            if p.as_char() == ',' {
                return false;
            }
        }
        if operand(&tt, after_ident) {
            return true;
        }
        after_ident = matches!(tt, TokenTree::Ident(_));
        cursor = next;
    }
    false
}

pub mod kw {
    syn::custom_keyword!(grammar);
    syn::custom_keyword!(rule);
    syn::custom_keyword!(paren);
    syn::custom_keyword!(brace);
    syn::custom_keyword!(recover);
    syn::custom_keyword!(peek);
    syn::custom_keyword!(not);
    syn::custom_keyword!(until);
    syn::custom_keyword!(import);
    syn::custom_keyword!(fail);
    syn::custom_keyword!(count);
    syn::custom_keyword!(fold);
    syn::custom_keyword!(par_fold);
    syn::custom_keyword!(lex);
    syn::custom_keyword!(spaced);
    syn::custom_keyword!(state);
    syn::custom_keyword!(interner);
    syn::custom_keyword!(input);
    syn::custom_keyword!(bytes);
    syn::custom_keyword!(collect);
}

fn parse_path_no_args(input: ParseStream) -> Result<Path> {
    let leading_colon = if input.peek(Token![::]) {
        Some(input.parse::<Token![::]>()?)
    } else {
        None
    };

    let mut segments = syn::punctuated::Punctuated::new();
    loop {
        let ident: Ident = rt::parse_ident(input)?;
        let arguments = syn::PathArguments::None;
        segments.push_value(syn::PathSegment { ident, arguments });

        if input.peek(Token![::]) {
            let punct = input.parse::<Token![::]>()?;
            segments.push_punct(punct);
        } else {
            break;
        }
    }

    Ok(Path {
        leading_colon,
        segments,
    })
}

#[derive(Debug, Clone)]
pub struct ExternRule {
    pub attrs: Vec<Attribute>,
    pub name: Ident,
    pub generics: Generics,
    pub params: Vec<RuleParameter>,
    pub return_type: Type,
}

impl Parse for ExternRule {
    fn parse(input: ParseStream) -> Result<Self> {
        let attrs = Attribute::parse_outer(input)?;
        let _ = input.parse::<Token![extern]>()?;
        let _ = input.parse::<kw::rule>()?;
        let name = rt::parse_ident(input)?;
        let generics: Generics = input.parse()?;

        let params = if input.peek(token::Paren) {
            let content;
            syn::parenthesized!(content in input);
            let mut params = Vec::new();
            while !content.is_empty() {
                params.push(content.parse()?);
                if content.peek(Token![,]) {
                    let _ = content.parse::<Token![,]>()?;
                }
            }
            params
        } else {
            Vec::new()
        };

        let _ = input.parse::<Token![->]>()?;
        let return_type = input.parse::<Type>()?;
        let _ = input.parse::<Token![;]>()?;

        Ok(ExternRule {
            attrs,
            name,
            generics,
            params,
            return_type,
        })
    }
}

#[derive(Debug, Clone)]
pub struct ImportedGrammar {
    pub path: Path,
    pub alias: Ident,
}

impl Parse for ImportedGrammar {
    fn parse(input: ParseStream) -> Result<Self> {
        let _ = input.parse::<kw::import>()?;
        let path = input.parse::<Path>()?; // No `grammar` keyword in path parsing
        let _ = input.parse::<Token![as]>()?;
        let alias = input.parse::<Ident>()?;
        let _ = input.parse::<Token![;]>()?;
        Ok(ImportedGrammar { path, alias })
    }
}

#[derive(Debug, Clone)]
pub struct GrammarDefinition {
    pub name: Ident,
    pub inherits: Option<InheritanceSpec>,
    pub uses: Vec<ItemUse>,
    pub rules: Vec<Rule>,
    pub extern_rules: Vec<ExternRule>,
    /// `state T;` - the user state this grammar declares it needs (ADR 20).
    pub state: Option<Type>,
    /// `interner I;` - the interner `ident` and `intern(…)` use (ADR 22).
    pub interner: Option<Type>,
    /// `input bytes;` - what the grammar's rules read (ADR 25).
    pub input: crate::model::InputKind,
    /// `collect L;` - the collection a bound repetition collects into,
    /// `L<T>` for elements of type `T`. `None` is `Vec`.
    pub collect: Option<Path>,
    pub imports: Vec<ImportedGrammar>,
}

/// Is the next item a `collect L;` declaration rather than a rule named
/// `collect`? Only a path and a `;` may follow the keyword, which no rule
/// header is.
fn peek_collect_decl(input: ParseStream) -> bool {
    let fork = input.fork();
    fork.parse::<kw::collect>().is_ok()
        && fork.call(Path::parse_mod_style).is_ok()
        && fork.peek(Token![;])
}

/// Is the next item an `extern rule`? Both it and an ordinary rule may carry
/// attributes - a doc comment is one - and both parse them first, so the
/// choice between them has to look past them rather than at the first token.
fn peek_extern_rule(input: ParseStream) -> bool {
    let fork = input.fork();
    Attribute::parse_outer(&fork).is_ok() && fork.peek(Token![extern])
}

impl Parse for GrammarDefinition {
    fn parse(input: ParseStream) -> Result<Self> {
        // Parse top-level imports that might appear before `grammar Name { ... }`
        let mut top_level_imports = Vec::new();
        while input.peek(kw::import) {
            top_level_imports.push(input.parse()?);
        }

        let _ = input.parse::<kw::grammar>()?;
        let name = rt::parse_ident(input)?;

        let inherits = if input.peek(Token![:]) {
            Some(input.parse::<InheritanceSpec>()?)
        } else {
            None
        };

        let content;
        let _ = syn::braced!(content in input);

        let mut uses = Vec::new();
        let mut rules = Vec::new();
        let mut extern_rules = Vec::new();
        let mut nested_imports = Vec::new();
        let mut state: Option<Type> = None;
        let mut interner: Option<Type> = None;
        let mut input_kind: Option<crate::model::InputKind> = None;
        let mut collect: Option<Path> = None;

        while !content.is_empty() {
            if content.peek(Token![use]) {
                uses.push(content.parse()?);
            } else if content.peek(kw::import) {
                nested_imports.push(content.parse()?);
            } else if content.peek(kw::state) && !content.peek2(Token![->]) {
                // `state T;` - a declaration, not a rule named `state`.
                let kw = content.parse::<kw::state>()?;
                let ty: Type = content.parse()?;
                let _ = content.parse::<Token![;]>()?;
                if state.is_some() {
                    return Err(syn::Error::new(
                        kw.span,
                        "a grammar declares at most one `state`; a grammar that \
                         needs two things in its state declares the type that \
                         holds both",
                    ));
                }
                state = Some(ty);
            } else if content.peek(kw::interner) && !content.peek2(Token![->]) {
                // `interner I;` - which interner `ident` interns into.
                let kw = content.parse::<kw::interner>()?;
                let ty: Type = content.parse()?;
                let _ = content.parse::<Token![;]>()?;
                if interner.is_some() {
                    return Err(syn::Error::new(
                        kw.span,
                        "a grammar declares at most one `interner`",
                    ));
                }
                interner = Some(ty);
            } else if content.peek(kw::input) && !content.peek2(Token![->]) {
                // `input bytes;` - the grammar reads bytes, not text.
                let kw = content.parse::<kw::input>()?;
                let _ = content.parse::<kw::bytes>().map_err(|e| {
                    syn::Error::new(e.span(), "expected `bytes`: a grammar reads `input bytes;`")
                })?;
                let _ = content.parse::<Token![;]>()?;
                if input_kind.is_some() {
                    return Err(syn::Error::new(
                        kw.span,
                        "a grammar declares its `input` at most once",
                    ));
                }
                input_kind = Some(crate::model::InputKind::Bytes);
            } else if peek_collect_decl(&content) {
                // `collect L;` - what a bound repetition collects into.
                let kw = content.parse::<kw::collect>()?;
                let path = content.call(Path::parse_mod_style)?;
                let _ = content.parse::<Token![;]>()?;
                if collect.is_some() {
                    return Err(syn::Error::new(
                        kw.span,
                        "a grammar declares at most one `collect`",
                    ));
                }
                collect = Some(path);
            } else if peek_extern_rule(&content) {
                extern_rules.push(content.parse()?);
            } else {
                // Try parsing as rule (it might have attributes)
                rules.push(content.parse()?);
            }
        }

        let mut imports = top_level_imports;
        imports.extend(nested_imports);

        resolve_value_arguments(&mut rules, &extern_rules)?;

        Ok(GrammarDefinition {
            name,
            inherits,
            uses,
            rules,
            extern_rules,
            state,
            interner,
            input: input_kind.unwrap_or_default(),
            collect,
            imports,
        })
    }
}

impl ToTokens for GrammarDefinition {
    fn to_tokens(&self, tokens: &mut TokenStream) {
        let name = &self.name;
        let inherits = &self.inherits;
        let uses = &self.uses;
        let rules = &self.rules;
        // extern_rules and imports are not currently emitted in ToTokens as they are structural metadata

        tokens.append_all(quote! {
            grammar #name #inherits {
                #(#uses)*
                #(#rules)*
            }
        });
    }
}

#[derive(Debug, Clone)]
pub struct InheritanceSpec {
    pub name: Ident,
}

impl Parse for InheritanceSpec {
    fn parse(input: ParseStream) -> Result<Self> {
        let _ = input.parse::<Token![:]>()?;
        let name = rt::parse_ident(input)?;
        Ok(InheritanceSpec { name })
    }
}

impl ToTokens for InheritanceSpec {
    fn to_tokens(&self, tokens: &mut TokenStream) {
        let name = &self.name;
        tokens.append_all(quote! { : #name });
    }
}

#[derive(Debug, Clone)]
pub struct RuleParameter {
    pub name: Ident,
    pub ty: Option<Type>,
}

impl Parse for RuleParameter {
    fn parse(input: ParseStream) -> Result<Self> {
        let name: Ident = input.parse()?;
        let ty = if input.peek(Token![:]) {
            let _ = input.parse::<Token![:]>()?;
            Some(input.parse()?)
        } else {
            None
        };
        Ok(RuleParameter { name, ty })
    }
}

impl ToTokens for RuleParameter {
    fn to_tokens(&self, tokens: &mut TokenStream) {
        let name = &self.name;
        if let Some(ty) = &self.ty {
            tokens.append_all(quote! { #name : #ty });
        } else {
            tokens.append_all(quote! { #name });
        }
    }
}

#[derive(Debug, Clone)]
pub struct Rule {
    pub attrs: Vec<Attribute>,
    pub vis: syn::Visibility,
    pub name: Ident,
    pub generics: Generics,
    pub params: Vec<RuleParameter>,
    pub return_type: Type,
    /// `# "…"` between the return type and the `=`: what this rule is, in the
    /// words a message should use when it fails at its own starting position.
    pub label: Option<String>,
    pub variants: Vec<RuleVariant>,
}

impl Parse for Rule {
    fn parse(input: ParseStream) -> Result<Self> {
        let attrs = Attribute::parse_outer(input)?;

        let vis: syn::Visibility = input.parse()?;

        if input.peek(kw::rule) {
            let _ = input.parse::<kw::rule>()?;
        }
        let name = rt::parse_ident(input)?;

        let generics: Generics = input.parse()?;

        let params = if input.peek(token::Paren) {
            let content;
            syn::parenthesized!(content in input);
            let mut params = Vec::new();
            while !content.is_empty() {
                params.push(content.parse()?);
                if content.peek(Token![,]) {
                    let _ = content.parse::<Token![,]>()?;
                }
            }
            params
        } else {
            Vec::new()
        };

        let return_type = if input.peek(Token![->]) {
            let _ = input.parse::<Token![->]>()?;
            input.parse::<Type>()?
        } else {
            syn::parse_quote!(())
        };

        // `# "…"` here labels the whole rule, where the same syntax after an
        // alternative labels only that one. A rule with several alternatives
        // had nowhere to hang a label before, which is exactly the case that
        // needs one: twelve token spellings where the word "expression"
        // belongs.
        let label = if input.peek(Token![#]) && input.peek2(syn::LitStr) {
            let _: Token![#] = input.parse()?;
            let lit: syn::LitStr = input.parse()?;
            Some(lit.value())
        } else {
            None
        };

        let capture_span = if input.peek(Token![@]) && input.peek2(Token![=]) {
            let _ = input.parse::<Token![@]>()?;
            let _ = input.parse::<Token![=]>()?;
            true
        } else {
            let _ = input.parse::<Token![=]>()?;
            false
        };

        scope::enter_rule(&params);
        let variants = RuleVariant::parse_list(input, capture_span)?;

        Ok(Rule {
            attrs,
            vis,
            name,
            generics,
            params,
            return_type,
            label,
            variants,
        })
    }
}

impl ToTokens for Rule {
    fn to_tokens(&self, tokens: &mut TokenStream) {
        let attrs = &self.attrs;
        let vis = &self.vis;
        let name = &self.name;
        let generics = &self.generics;
        let ret = &self.return_type;
        let variants = &self.variants;

        let params_tokens = if self.params.is_empty() {
            quote! {}
        } else {
            let params = &self.params;
            quote! { ( #(#params),* ) }
        };

        let mut variants_tokens = TokenStream::new();
        for (i, v) in variants.iter().enumerate() {
            if i > 0 {
                token::Or::default().to_tokens(&mut variants_tokens);
            }
            v.to_tokens(&mut variants_tokens);
        }

        // We don't have explicit access to capture_span here to re-emit it,
        // but RuleVariant knows about with_span which is derived from it.
        // However, standard ToTokens for Rule usually reconstructs the syntax.
        // If we want to support round-tripping or accurate ToTokens, we should store capture_span in Rule.
        // But for now, just emitting = is standard. If the variants use it, fine.

        let label_tokens = match &self.label {
            Some(l) => quote! { # #l },
            None => quote! {},
        };

        tokens.append_all(quote! {
            #(#attrs)*
            #vis rule #name #generics #params_tokens -> #ret #label_tokens = #variants_tokens
        });
    }
}

impl Rule {
    pub fn parse_all(input: ParseStream) -> Result<Vec<Self>> {
        let mut rules = Vec::new();
        while !input.is_empty() {
            rules.push(input.parse()?);
        }
        Ok(rules)
    }
}

#[derive(Debug, Clone)]
pub struct RuleVariant {
    pub pattern: Vec<Pattern>,
    pub label: Option<String>,
    pub action: TokenStream,
    pub with_span: bool,
    pub is_explicit: bool,
}

impl RuleVariant {
    pub fn parse_list(input: ParseStream, capture_span: bool) -> Result<Vec<Self>> {
        let mut variants = Vec::new();
        let rule_scope = scope::mark();
        loop {
            scope::reset(rule_scope);
            let mut pattern: Vec<Pattern> = Vec::new();
            while !input.is_empty()
                && !input.peek(Token![->])
                && !input.peek(Token![|])
                && !input.peek(Token![#])
                && !input.peek(kw::rule)
            {
                // Lookahead to detect start of next rule:
                // 1. Ident followed by `=` (e.g. `next_rule = ...`); a call
                // followed by a cut (`sep => ...`) is not one: `peek2` of `=`
                // also matches the first character of `=>`.
                if input.peek(Ident) && input.peek2(Token![=]) && !input.peek2(Token![=>]) {
                    break;
                }
                // 2. Ident followed by `@` then `=`
                if input.peek(Ident) && input.peek2(Token![@]) && input.peek3(Token![=]) {
                    break;
                }
                // 3. `pub` keyword (e.g. `pub rule ...` or `pub next_rule ...`)
                if input.peek(Token![pub]) {
                    break;
                }

                let p: Pattern = input.parse()?;
                scope::bind(&p);
                pattern.push(p);
            }

            let label = if input.peek(Token![#]) && input.peek2(syn::LitStr) {
                let _ = input.parse::<Token![#]>()?;
                let lit: syn::LitStr = input.parse()?;
                Some(lit.value())
            } else {
                None
            };

            let mut is_explicit = false;
            let action = if input.peek(Token![->]) {
                is_explicit = true;
                let _ = input.parse::<Token![->]>()?;
                let content;
                syn::braced!(content in input);
                content.parse()?
            } else {
                let mut bindings = Vec::new();
                for p in &pattern {
                    p.collect_bindings(&mut bindings);
                }

                if bindings.is_empty() {
                    quote! { () }
                } else if bindings.len() == 1 {
                    let b = &bindings[0];
                    quote! { #b }
                } else {
                    quote! { ( #(#bindings),* ) }
                }
            };

            variants.push(RuleVariant {
                pattern,
                label,
                action,
                with_span: capture_span,
                is_explicit,
            });

            if input.peek(Token![|]) {
                let _ = input.parse::<Token![|]>()?;
            } else {
                break;
            }
        }
        Ok(variants)
    }
}

impl ToTokens for RuleVariant {
    fn to_tokens(&self, tokens: &mut TokenStream) {
        let pattern = &self.pattern;
        let action = &self.action;
        let label = if let Some(l) = &self.label {
            let l_lit = syn::LitStr::new(l, proc_macro2::Span::call_site());
            quote! { # #l_lit }
        } else {
            quote! {}
        };

        if self.is_explicit {
            tokens.append_all(quote! {
                #(#pattern)* #label -> { #action }
            });
        } else {
            tokens.append_all(quote! {
                #(#pattern)* #label
            });
        }
    }
}

#[derive(Debug, Clone)]
pub enum Argument {
    Positional(Pattern),
    Named(Ident, Pattern),
    /// An argument that mentions a value in scope: a Rust expression, passed
    /// to the rule's parameter as it is (ADR 26 D2). The name, if the
    /// argument was written `name = …`.
    Value(Option<Ident>, Box<syn::Expr>),
}

impl Parse for Argument {
    fn parse(input: ParseStream) -> Result<Self> {
        let name = if input.peek(Ident) && input.peek2(Token![=]) && !input.peek2(Token![==]) {
            let name: Ident = input.parse()?;
            let _ = input.parse::<Token![=]>()?;
            Some(name)
        } else {
            None
        };
        if mentions_value(input) {
            let e: syn::Expr = input.parse()?;
            return Ok(Argument::Value(name, Box::new(e)));
        }
        // A pattern, as before - unless a named argument is not one, or is
        // one that does not fill the argument (`n = -1`, `n = 2 * 3`): then
        // an expression, if that is what it is. Both were errors before.
        let ends = |s: ParseStream| s.is_empty() || s.peek(Token![,]);
        let fork = input.fork();
        let pattern = fork.parse::<Pattern>();
        if name.is_some() && !(pattern.is_ok() && ends(&fork)) {
            let fork = input.fork();
            if fork.parse::<syn::Expr>().is_ok() && ends(&fork) {
                let e: syn::Expr = input.parse()?;
                return Ok(Argument::Value(name, Box::new(e)));
            }
        }
        let val: Pattern = input.parse()?;
        Ok(match name {
            Some(name) => Argument::Named(name, val),
            None => Argument::Positional(val),
        })
    }
}

impl ToTokens for Argument {
    fn to_tokens(&self, tokens: &mut TokenStream) {
        match self {
            Argument::Positional(p) => p.to_tokens(tokens),
            Argument::Named(n, p) => {
                n.to_tokens(tokens);
                token::Eq::default().to_tokens(tokens);
                p.to_tokens(tokens);
            }
            Argument::Value(n, e) => {
                if let Some(n) = n {
                    n.to_tokens(tokens);
                    token::Eq::default().to_tokens(tokens);
                }
                e.to_tokens(tokens);
            }
        }
    }
}

/// A sequence of patterns with an optional action and label.
pub type GroupAlternative = (Vec<Pattern>, Option<TokenStream>, Option<String>);

#[derive(Debug, Clone)]
pub enum Pattern {
    Cut(Token![=>]),
    Lit {
        binding: Option<Ident>,
        lit: Lit,
    },
    RuleCall {
        binding: Option<Ident>,
        rule_path: Path,
        generics: Vec<Type>,
        args: Vec<Argument>,
    },
    Group {
        binding: Option<Ident>,
        alts: Vec<GroupAlternative>,
        token: token::Paren,
    },
    Bracketed {
        binding: Option<Ident>,
        patterns: Vec<Pattern>,
        token: token::Bracket,
    },
    Braced {
        binding: Option<Ident>,
        patterns: Vec<Pattern>,
        token: token::Brace,
    },
    Parenthesized {
        binding: Option<Ident>,
        patterns: Vec<Pattern>,
        kw_token: kw::paren,
        token: token::Paren,
    },
    Optional(Box<Pattern>, Token![?]),
    Repeat(Box<Pattern>, Token![*]),
    Plus(Box<Pattern>, Token![+]),
    /// `p{n}`, `p{n,}`, `p{n,m}` - a repetition with explicit bounds.
    Bounded {
        pattern: Box<Pattern>,
        min: usize,
        /// `None` for an open upper bound (`p{n,}`).
        max: Option<usize>,
        /// Bounds that are expressions over values (ADR 26 D3). `min` and
        /// `max` are then 0 and open: what the analyses may assume.
        dynamic: Option<Box<DynBounds>>,
        token: token::Brace,
    },
    SpanBinding(Box<Pattern>, Ident, Token![@]),
    Recover {
        binding: Option<Ident>,
        body: Box<Pattern>,
        sync: Box<Pattern>,
        /// `recover(body, sync, |e, at| …)`: what a failed `body`'s value is.
        make: Option<Box<syn::Expr>>,
        kw_token: kw::recover,
    },
    /// `peek(p)`; the binding is the one of `name:peek(p)`.
    Peek(Box<Pattern>, Option<Ident>, kw::peek),
    Not(Box<Pattern>, kw::not),
    Until {
        binding: Option<Ident>,
        pattern: Box<Pattern>,
        /// `until(t; max: n)` or `until(t; keep: n)` (ADR 31).
        limit: Option<UntilLimit>,
        kw_token: kw::until,
    },
    Count {
        binding: Option<Ident>,
        pattern: Box<Pattern>,
        kw_token: kw::count,
    },
    Fold {
        binding: Option<Ident>,
        pattern: Box<Pattern>,
        // Boxed: a bare `syn::Expr` is ~260 bytes, and two of them would make
        // this variant four times the size of the next largest, a cost every
        // `Pattern` in the grammar would carry.
        init: Box<syn::Expr>,
        step: Box<syn::Expr>,
        /// `par_fold(rule, init, step, merge)`: how two accumulators combine.
        /// `None` for a plain `fold`.
        merge: Option<Box<syn::Expr>>,
        /// `fold(rule, init, step, sep = p)`: a pattern matched between two
        /// items. Its value is dropped.
        sep: Option<Box<Pattern>>,
        /// `min = n`: the fewest items the fold accepts (default 0).
        min: usize,
        /// `max = n`: the most items the fold takes (default unbounded).
        max: Option<usize>,
        /// `min = expr` / `max = expr`: a side computed where the parser gets
        /// here (ADR 26 D3, as `item{lo, hi}`). Its literal field above is
        /// then the default (`min` 0, `max` unbounded), so the analyses see
        /// what any count allows. Boxed: absent in nearly every fold.
        computed: Option<Box<FoldBounds>>,
        /// The span of the keyword, `fold` or `par_fold`.
        kw_span: proc_macro2::Span,
    },
    LexicalScope(Box<Pattern>, kw::lex),
    SpacedScope(Box<Pattern>, kw::spaced),
    Fail {
        message: Option<Lit>,
        kw_token: kw::fail,
    },
    /// `if(cond)` / `if(cond, "message")`: matches nothing, and only where
    /// `cond` holds (ADR 26 D4).
    Guard {
        cond: Box<syn::Expr>,
        message: Option<syn::LitStr>,
        kw_token: Token![if],
    },
}

/// The computed sides of a fold's `min` and `max`; `None` is a literal side.
#[derive(Debug, Clone)]
pub struct FoldBounds {
    pub min: Option<syn::Expr>,
    pub max: Option<syn::Expr>,
}

/// The bounds of a repetition that are computed (ADR 26 D3): `{e}`, `{e,}`,
/// `{a, b}`, each an expression of any integer type.
#[derive(Debug, Clone)]
pub struct DynBounds {
    pub min: syn::Expr,
    pub max: DynMax,
}

#[derive(Debug, Clone)]
pub enum DynMax {
    /// `{e}`: exactly `min`.
    Exact,
    /// `{e,}`.
    Open,
    /// `{a, b}`.
    To(Box<syn::Expr>),
}

impl Pattern {
    fn wrap_sequence(patterns: Vec<Pattern>) -> Pattern {
        if patterns.len() == 1 {
            patterns.into_iter().next().unwrap()
        } else {
            Pattern::Group {
                binding: None,
                alts: vec![(patterns, None, None)],
                token: token::Paren::default(),
            }
        }
    }

    pub fn collect_bindings(&self, acc: &mut Vec<Ident>) {
        match self {
            Pattern::Lit { binding, .. } | Pattern::RuleCall { binding, .. } => {
                acc.extend(binding.clone());
            }
            // A bound group or wrapper names its whole value, so the bindings
            // inside it are not visible to the surrounding action. For a
            // fold that value is the accumulator; the element's own bindings
            // live inside `step`.
            Pattern::Group {
                binding: Some(b), ..
            }
            | Pattern::Bracketed {
                binding: Some(b), ..
            }
            | Pattern::Braced {
                binding: Some(b), ..
            }
            | Pattern::Parenthesized {
                binding: Some(b), ..
            }
            | Pattern::Recover {
                binding: Some(b), ..
            }
            | Pattern::Peek(_, Some(b), _)
            | Pattern::Until {
                binding: Some(b), ..
            }
            | Pattern::Count {
                binding: Some(b), ..
            }
            | Pattern::Fold {
                binding: Some(b), ..
            } => acc.push(b.clone()),
            // Unbound, they let them through. A group's alternatives with an
            // action of their own keep theirs.
            Pattern::Group { alts, .. } => alts
                .iter()
                .filter(|(_, action, _)| action.is_none())
                .flat_map(|(pats, _, _)| pats)
                .for_each(|p| p.collect_bindings(acc)),
            Pattern::Bracketed { patterns, .. }
            | Pattern::Braced { patterns, .. }
            | Pattern::Parenthesized { patterns, .. } => {
                patterns.iter().for_each(|p| p.collect_bindings(acc));
            }
            Pattern::Recover { body: p, .. }
            | Pattern::Peek(p, None, _)
            | Pattern::Until { pattern: p, .. }
            | Pattern::Count { pattern: p, .. }
            | Pattern::Fold { pattern: p, .. }
            | Pattern::Optional(p, _)
            | Pattern::Repeat(p, _)
            | Pattern::Plus(p, _)
            | Pattern::Bounded { pattern: p, .. }
            | Pattern::Not(p, _)
            | Pattern::LexicalScope(p, _)
            | Pattern::SpacedScope(p, _) => p.collect_bindings(acc),
            Pattern::SpanBinding(p, id, _) => {
                acc.push(id.clone());
                p.collect_bindings(acc);
            }
            Pattern::Fail { .. } | Pattern::Guard { .. } | Pattern::Cut(_) => {}
        }
    }

    pub fn has_binding(&self) -> bool {
        match self {
            Pattern::Lit { binding, .. } => binding.is_some(),
            Pattern::RuleCall { binding, .. } => binding.is_some(),
            Pattern::Group { binding, alts, .. } => {
                if binding.is_some() {
                    return true;
                }
                alts.iter().any(|(pats, action, _)| {
                    action.is_none() && pats.iter().any(|p| p.has_binding())
                })
            }
            Pattern::Bracketed {
                binding, patterns, ..
            } => binding.is_some() || patterns.iter().any(|p| p.has_binding()),
            Pattern::Braced {
                binding, patterns, ..
            } => binding.is_some() || patterns.iter().any(|p| p.has_binding()),
            Pattern::Parenthesized {
                binding, patterns, ..
            } => binding.is_some() || patterns.iter().any(|p| p.has_binding()),
            Pattern::Optional(p, _) => p.has_binding(),
            Pattern::Repeat(p, _) => p.has_binding(),
            Pattern::Plus(p, _) => p.has_binding(),
            Pattern::Bounded { pattern, .. } => pattern.has_binding(),
            Pattern::SpanBinding(..) => true,
            Pattern::Recover {
                binding,
                body,
                sync,
                ..
            } => binding.is_some() || body.has_binding() || sync.has_binding(),
            Pattern::Peek(p, binding, _) => binding.is_some() || p.has_binding(),
            Pattern::Not(p, _) => p.has_binding(),
            Pattern::Until {
                binding, pattern, ..
            } => binding.is_some() || pattern.has_binding(),
            Pattern::Count {
                binding, pattern, ..
            } => binding.is_some() || pattern.has_binding(),
            Pattern::Fold {
                binding, pattern, ..
            } => binding.is_some() || pattern.has_binding(),
            Pattern::LexicalScope(p, _) => p.has_binding(),
            Pattern::SpacedScope(p, _) => p.has_binding(),
            Pattern::Fail { .. } | Pattern::Guard { .. } => false,
            Pattern::Cut(_) => false,
        }
    }
}

/// Is the brace group at the cursor a repetition bound (`{2}`, `{1,}`, `{1,2}`)
/// rather than the braced-delimiter pattern (`{ inner }`)? Decided by the first
/// token inside: a bound always starts with an integer, and a delimiter pattern
/// matching a bare integer literal (`{ 2 }`) has no use - the grammar would be
/// matching the character `2` between braces, which is written `"{" "2" "}"`.
fn starts_repeat_bounds(input: ParseStream) -> bool {
    if !input.peek(token::Brace) {
        return false;
    }
    let fork = input.fork();
    let peek_inside = |s: ParseStream| -> Result<bool> {
        let content;
        let _ = syn::braced!(content in s);
        if content.peek(syn::LitInt) {
            return Ok(true);
        }
        // Or with a value in scope (ADR 26 D3): `" "{n}`.
        Ok(content.peek(Ident) && scope::contains(&content.parse::<Ident>()?.to_string()))
    };
    peek_inside(&fork).unwrap_or(false)
}

/// Would this brace content be read back as a repetition bound rather than as
/// a braced-delimiter pattern? The mirror of [`starts_repeat_bounds`], for the
/// re-emission side.
fn starts_with_int_literal(patterns: &[Pattern]) -> bool {
    matches!(
        patterns.first(),
        Some(Pattern::Lit {
            lit: Lit::Int(_),
            ..
        })
    )
}

/// Parses `{n}`, `{n,}` or `{n,m}`. Only called once [`starts_repeat_bounds`]
/// has established that this brace group is a bound, so every error here is a
/// malformed bound and is reported as such.
#[allow(clippy::type_complexity)]
fn parse_repeat_bounds(
    input: ParseStream,
) -> Result<(usize, Option<usize>, Option<Box<DynBounds>>, token::Brace)> {
    let content;
    let token = syn::braced!(content in input);

    // Integers and a comma are the bounds as they always were; anything else
    // is computed.
    let literal = content
        .cursor()
        .token_stream()
        .into_iter()
        .all(|t| match t {
            proc_macro2::TokenTree::Literal(_) => true,
            proc_macro2::TokenTree::Punct(p) => p.as_char() == ',',
            _ => false,
        });
    if !literal {
        let min: syn::Expr = content.parse()?;
        let max = if content.peek(Token![,]) {
            content.parse::<Token![,]>()?;
            if content.is_empty() {
                DynMax::Open
            } else {
                DynMax::To(Box::new(content.parse()?))
            }
        } else {
            DynMax::Exact
        };
        if !content.is_empty() {
            return Err(
                content.error("expected the end of the repetition bound: `{n}`, `{n,}` or `{n,m}`")
            );
        }
        return Ok((0, None, Some(Box::new(DynBounds { min, max })), token));
    }

    let min_lit: syn::LitInt = content.parse()?;
    let min: usize = min_lit.base10_parse()?;

    let max = if content.peek(Token![,]) {
        content.parse::<Token![,]>()?;
        if content.is_empty() {
            None
        } else {
            let max_lit: syn::LitInt = content.parse()?;
            let max: usize = max_lit.base10_parse()?;
            if max == 0 {
                return Err(syn::Error::new(
                    max_lit.span(),
                    "an upper bound of 0 matches nothing - remove the pattern instead",
                ));
            }
            if max < min {
                return Err(syn::Error::new(
                    max_lit.span(),
                    format!("upper bound {max} is below the lower bound {min}"),
                ));
            }
            Some(max)
        }
    } else {
        if min == 0 {
            return Err(syn::Error::new(
                min_lit.span(),
                "`{0}` matches nothing - remove the pattern instead",
            ));
        }
        Some(min)
    };

    if !content.is_empty() {
        return Err(
            content.error("expected the end of the repetition bound: `{n}`, `{n,}` or `{n,m}`")
        );
    }

    Ok((min, max, None, token))
}

impl Parse for Pattern {
    fn parse(input: ParseStream) -> Result<Self> {
        let mut pat = parse_atom(input)?;

        loop {
            if input.peek(Token![*]) {
                let token = input.parse::<Token![*]>()?;
                pat = Pattern::Repeat(Box::new(pat), token);
            } else if input.peek(Token![+]) {
                let token = input.parse::<Token![+]>()?;
                pat = Pattern::Plus(Box::new(pat), token);
            } else if input.peek(Token![?]) {
                let token = input.parse::<Token![?]>()?;
                pat = Pattern::Optional(Box::new(pat), token);
            } else if starts_repeat_bounds(input) {
                // `p{n,m}`. A brace group is also the *braced delimiter*
                // pattern (`{ inner }`), so only one whose content starts with
                // an integer is read as a bound - and once it does, a malformed
                // bound is an error rather than a confusing "expected pattern"
                // from the delimiter parser.
                let (min, max, dynamic, token) = parse_repeat_bounds(input)?;
                pat = Pattern::Bounded {
                    pattern: Box::new(pat),
                    min,
                    max,
                    dynamic,
                    token,
                };
            } else if input.peek(Token![@]) {
                let token = input.parse::<Token![@]>()?;
                let ident = input.parse::<Ident>()?;
                pat = Pattern::SpanBinding(Box::new(pat), ident, token);
            } else {
                break;
            }
        }
        Ok(pat)
    }
}

/// `until(p)` or `until(p; max: n)` back as tokens.
fn until_to_tokens(pattern: &Pattern, limit: Option<&UntilLimit>, tokens: &mut TokenStream) {
    kw::until::default().to_tokens(tokens);
    token::Paren::default().surround(tokens, |t| {
        pattern.to_tokens(t);
        if let Some(l) = limit {
            token::Semi::default().to_tokens(t);
            l.name.to_tokens(t);
            token::Colon::default().to_tokens(t);
            l.value.to_tokens(t);
        }
    });
}

impl ToTokens for Pattern {
    fn to_tokens(&self, tokens: &mut TokenStream) {
        match self {
            Pattern::Cut(_) => {
                token::FatArrow::default().to_tokens(tokens);
            }
            Pattern::Lit { binding, lit } => {
                binding_to_tokens(binding.as_ref(), tokens);
                lit.to_tokens(tokens);
            }
            Pattern::RuleCall { .. } => self.rule_call_to_tokens(tokens),
            Pattern::Group { .. }
            | Pattern::Bracketed { .. }
            | Pattern::Braced { .. }
            | Pattern::Parenthesized { .. } => self.delimited_to_tokens(tokens),
            Pattern::Optional(p, _) => {
                p.to_tokens(tokens);
                token::Question::default().to_tokens(tokens);
            }
            Pattern::Repeat(p, _) => {
                p.to_tokens(tokens);
                token::Star::default().to_tokens(tokens);
            }
            Pattern::Plus(p, _) => {
                p.to_tokens(tokens);
                token::Plus::default().to_tokens(tokens);
            }
            Pattern::Bounded { .. } => self.bounded_to_tokens(tokens),
            Pattern::SpanBinding(p, id, _) => {
                p.to_tokens(tokens);
                token::At::default().to_tokens(tokens);
                id.to_tokens(tokens);
            }
            Pattern::Recover { .. } => self.recover_to_tokens(tokens),
            Pattern::Peek(p, binding, _) => {
                binding_to_tokens(binding.as_ref(), tokens);
                keyword_call(&kw::peek::default(), p, tokens);
            }
            Pattern::Not(p, _) => {
                keyword_call(&kw::not::default(), p, tokens);
            }
            Pattern::Until {
                binding,
                pattern,
                limit,
                ..
            } => {
                binding_to_tokens(binding.as_ref(), tokens);
                until_to_tokens(pattern, limit.as_ref(), tokens);
            }
            Pattern::Count {
                binding, pattern, ..
            } => {
                binding_to_tokens(binding.as_ref(), tokens);
                keyword_call(&kw::count::default(), pattern, tokens);
            }
            Pattern::Fold { .. } => self.fold_to_tokens(tokens),
            Pattern::LexicalScope(pattern, kw_token) => {
                keyword_call(&kw_token, pattern, tokens);
            }
            Pattern::SpacedScope(pattern, kw_token) => {
                keyword_call(&kw_token, pattern, tokens);
            }
            Pattern::Fail { message, kw_token } => {
                kw_token.to_tokens(tokens);
                if let Some(m) = message {
                    token::Paren::default().surround(tokens, |t| {
                        m.to_tokens(t);
                    });
                }
            }
            Pattern::Guard {
                cond,
                message,
                kw_token,
            } => {
                kw_token.to_tokens(tokens);
                token::Paren::default().surround(tokens, |t| {
                    cond.to_tokens(t);
                    if let Some(m) = message {
                        token::Comma::default().to_tokens(t);
                        m.to_tokens(t);
                    }
                });
            }
        }
    }
}

/// The arms of [`ToTokens for Pattern`](Pattern::to_tokens) too long to
/// stay in its `match`.
impl Pattern {
    /// A delimited group, as [`parse_delimited`] reads it.
    fn delimited_to_tokens(&self, tokens: &mut TokenStream) {
        match self {
            Pattern::Group { .. } => self.group_to_tokens(tokens),
            Pattern::Bracketed {
                binding, patterns, ..
            } => {
                binding_to_tokens(binding.as_ref(), tokens);
                token::Bracket::default().surround(tokens, |t| t.append_all(patterns));
            }
            Pattern::Braced { .. } => self.braced_to_tokens(tokens),
            Pattern::Parenthesized {
                binding, patterns, ..
            } => {
                binding_to_tokens(binding.as_ref(), tokens);
                kw::paren::default().to_tokens(tokens);
                token::Paren::default().surround(tokens, |t| t.append_all(patterns));
            }
            _ => unreachable!("called only on a delimited group"),
        }
    }

    /// `recover(body, sync)`, with the closure where there is one.
    fn recover_to_tokens(&self, tokens: &mut TokenStream) {
        let Pattern::Recover {
            binding,
            body,
            sync,
            make,
            ..
        } = self
        else {
            unreachable!("only a `recover` gets here");
        };
        binding_to_tokens(binding.as_ref(), tokens);
        kw::recover::default().to_tokens(tokens);
        token::Paren::default().surround(tokens, |t| {
            body.to_tokens(t);
            token::Comma::default().to_tokens(t);
            sync.to_tokens(t);
            if let Some(make) = make {
                token::Comma::default().to_tokens(t);
                make.to_tokens(t);
            }
        });
    }

    /// `p{n}`, `p{n,}`, `p{n,m}`, with literal or computed bounds.
    fn bounded_to_tokens(&self, tokens: &mut TokenStream) {
        match self {
            Pattern::Bounded {
                pattern,
                dynamic: Some(d),
                ..
            } => {
                pattern.to_tokens(tokens);
                token::Brace::default().surround(tokens, |t| {
                    d.min.to_tokens(t);
                    match &d.max {
                        DynMax::Exact => {}
                        DynMax::Open => token::Comma::default().to_tokens(t),
                        DynMax::To(e) => {
                            token::Comma::default().to_tokens(t);
                            e.to_tokens(t);
                        }
                    }
                });
            }
            Pattern::Bounded {
                pattern, min, max, ..
            } => {
                pattern.to_tokens(tokens);
                token::Brace::default().surround(tokens, |t| {
                    proc_macro2::Literal::usize_unsuffixed(*min).to_tokens(t);
                    match max {
                        Some(m) if m == min => {}
                        Some(m) => {
                            token::Comma::default().to_tokens(t);
                            proc_macro2::Literal::usize_unsuffixed(*m).to_tokens(t);
                        }
                        None => token::Comma::default().to_tokens(t),
                    }
                });
            }
            _ => unreachable!("called only on `Pattern::Bounded`"),
        }
    }

    fn fold_to_tokens(&self, tokens: &mut TokenStream) {
        let Pattern::Fold {
            binding,
            pattern,
            init,
            step,
            merge,
            sep,
            min,
            max,
            computed,
            ..
        } = self
        else {
            unreachable!("called only on `Pattern::Fold`")
        };
        binding_to_tokens(binding.as_ref(), tokens);
        if merge.is_some() {
            kw::par_fold::default().to_tokens(tokens);
        } else {
            kw::fold::default().to_tokens(tokens);
        }
        token::Paren::default().surround(tokens, |t| {
            pattern.to_tokens(t);
            token::Comma::default().to_tokens(t);
            init.to_tokens(t);
            token::Comma::default().to_tokens(t);
            step.to_tokens(t);
            if let Some(m) = merge {
                token::Comma::default().to_tokens(t);
                m.to_tokens(t);
            }
            let int = |n: usize| syn::LitInt::new(&n.to_string(), Span::call_site());
            if let Some(sep) = sep {
                named_arg("sep", sep, t);
            }
            if *min > 0 {
                named_arg("min", &int(*min), t);
            }
            if let Some(m) = max {
                named_arg("max", &int(*m), t);
            }
            let computed = computed.as_deref();
            for (name, e) in [
                ("min", computed.and_then(|c| c.min.as_ref())),
                ("max", computed.and_then(|c| c.max.as_ref())),
            ] {
                if let Some(e) = e {
                    named_arg(name, e, t);
                }
            }
        });
    }

    fn group_to_tokens(&self, tokens: &mut TokenStream) {
        let Pattern::Group { binding, alts, .. } = self else {
            unreachable!("called only on `Pattern::Group`")
        };
        binding_to_tokens(binding.as_ref(), tokens);
        token::Paren::default().surround(tokens, |t| {
            for (i, (seq, action, label)) in alts.iter().enumerate() {
                if i > 0 {
                    token::Or::default().to_tokens(t);
                }
                for p in seq {
                    p.to_tokens(t);
                }
                if let Some(a) = action {
                    token::RArrow::default().to_tokens(t);
                    token::Brace::default().surround(t, |t2| a.to_tokens(t2));
                }
                if let Some(l) = label {
                    token::Pound::default().to_tokens(t);
                    syn::LitStr::new(l, proc_macro2::Span::call_site()).to_tokens(t);
                }
            }
        });
    }

    fn braced_to_tokens(&self, tokens: &mut TokenStream) {
        let Pattern::Braced {
            binding, patterns, ..
        } = self
        else {
            unreachable!("called only on `Pattern::Braced`")
        };
        binding_to_tokens(binding.as_ref(), tokens);
        // Re-emitting `{ 2 … }` would come back as a repetition bound
        // on the preceding pattern, so the one content that needs the
        // keyword form goes out in it.
        if starts_with_int_literal(patterns) {
            kw::brace::default().to_tokens(tokens);
            token::Paren::default().surround(tokens, |t| {
                for p in patterns {
                    p.to_tokens(t);
                }
            });
        } else {
            token::Brace::default().surround(tokens, |t| {
                for p in patterns {
                    p.to_tokens(t);
                }
            });
        }
    }

    fn rule_call_to_tokens(&self, tokens: &mut TokenStream) {
        let Pattern::RuleCall {
            binding,
            rule_path,
            generics,
            args,
        } = self
        else {
            unreachable!("called only on `Pattern::RuleCall`")
        };
        binding_to_tokens(binding.as_ref(), tokens);
        rule_path.to_tokens(tokens);
        if !generics.is_empty() {
            token::Lt::default().to_tokens(tokens);
            comma_separated(generics, tokens);
            token::Gt::default().to_tokens(tokens);
        }
        if !args.is_empty() {
            token::Paren::default().surround(tokens, |t| comma_separated(args, t));
        }
    }
}

/// `name:` before a bound pattern, nothing before an unbound one.
fn binding_to_tokens(binding: Option<&Ident>, tokens: &mut TokenStream) {
    if let Some(b) = binding {
        b.to_tokens(tokens);
        token::Colon::default().to_tokens(tokens);
    }
}

/// `a, b, c`, without a trailing comma.
fn comma_separated<T: ToTokens>(items: &[T], tokens: &mut TokenStream) {
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            token::Comma::default().to_tokens(tokens);
        }
        item.to_tokens(tokens);
    }
}

/// `keyword(inner)`.
fn keyword_call(keyword: &impl ToTokens, inner: &impl ToTokens, tokens: &mut TokenStream) {
    keyword.to_tokens(tokens);
    token::Paren::default().surround(tokens, |t| inner.to_tokens(t));
}

/// `, name = value`: a named argument after the positional ones of a fold.
fn named_arg(name: &str, value: &impl ToTokens, tokens: &mut TokenStream) {
    token::Comma::default().to_tokens(tokens);
    Ident::new(name, Span::call_site()).to_tokens(tokens);
    token::Eq::default().to_tokens(tokens);
    value.to_tokens(tokens);
}

/// A binding inside `peek(…)` or `not(…)` would name a value the generated
/// code never has; it is an error at the binding, not a missing variable in
/// the action.
fn reject_inner_binding(inner: &Pattern, message: &str) -> Result<()> {
    if !inner.has_binding() {
        return Ok(());
    }
    let mut names = Vec::new();
    inner.collect_bindings(&mut names);
    match names.first() {
        Some(name) => Err(syn::Error::new(name.span(), message)),
        None => Err(syn::Error::new_spanned(inner, message)),
    }
}

fn parse_atom(input: ParseStream) -> Result<Pattern> {
    // 1. Check for binding
    let binding = rt::attempt(input, |input| {
        let id: Ident = input.parse()?;
        let _ = input.parse::<Token![:]>()?;
        Ok(id)
    })?;

    if input.peek(Token![=>]) {
        if binding.is_some() {
            return Err(input.error("Cut operator cannot be bound."));
        }
        let token = input.parse::<Token![=>]>()?;
        Ok(Pattern::Cut(token))
    } else if input.peek(Token![!]) {
        Err(input
            .error("The '!' operator is not supported. Use 'not(pattern)' for negative lookahead."))
    } else if input.peek(Token![&]) {
        Err(input.error(
            "The '&' operator is not supported. Use 'peek(pattern)' for positive lookahead.",
        ))
    } else if input.peek(Token![~]) {
        Err(input.error("The '~' operator is not supported. Use the '=>' cut operator instead"))
    } else if input.peek(Lit) {
        let lit: Lit = input.parse()?;
        // Char literals are preserved as is.
        Ok(Pattern::Lit { binding, lit })
    } else if input.peek(token::Bracket)
        || input.peek(token::Brace)
        || input.peek(kw::paren)
        || input.peek(kw::brace)
        || input.peek(token::Paren)
    {
        parse_delimited(input, binding)
    } else if input.peek(kw::recover) {
        parse_recover(input, binding)
    } else if input.peek(Token![if]) {
        parse_guard(input, binding)
    } else if input.peek(kw::peek) {
        parse_peek(input, binding)
    } else if input.peek(kw::not) {
        parse_not(input, binding)
    } else if input.peek(kw::until) {
        parse_until(input, binding)
    } else if input.peek(kw::fold) || input.peek(kw::par_fold) {
        parse_fold(input, binding)
    } else if input.peek(kw::count) {
        let kw_token = input.parse::<kw::count>()?;
        let content;
        syn::parenthesized!(content in input);
        let inner = content.parse()?;
        Ok(Pattern::Count {
            binding,
            pattern: Box::new(inner),
            kw_token,
        })
    } else if input.peek(kw::lex) {
        let kw_token = input.parse::<kw::lex>()?;
        let content;
        syn::parenthesized!(content in input);
        let patterns = parse_pattern_list(&content)?;
        Ok(Pattern::LexicalScope(
            Box::new(Pattern::wrap_sequence(patterns)),
            kw_token,
        ))
    } else if input.peek(kw::spaced) {
        let kw_token = input.parse::<kw::spaced>()?;
        let content;
        syn::parenthesized!(content in input);
        let patterns = parse_pattern_list(&content)?;
        Ok(Pattern::SpacedScope(
            Box::new(Pattern::wrap_sequence(patterns)),
            kw_token,
        ))
    } else if input.peek(kw::fail) {
        parse_fail(input, binding)
    } else {
        parse_rule_call(input, binding)
    }
}

/// A delimited group: `[…]`, `{…}`, `paren(…)`, `brace(…)` or `(…)`.
fn parse_delimited(input: ParseStream, binding: Option<Ident>) -> Result<Pattern> {
    if input.peek(token::Bracket) {
        let content;
        let token = syn::bracketed!(content in input);
        Ok(Pattern::Bracketed {
            binding,
            patterns: parse_pattern_list(&content)?,
            token,
        })
    } else if input.peek(token::Brace) {
        let content;
        let token = syn::braced!(content in input);
        Ok(Pattern::Braced {
            binding,
            patterns: parse_pattern_list(&content)?,
            token,
        })
    } else if input.peek(kw::paren) {
        let kw = input.parse::<kw::paren>()?;
        let content;
        let token = syn::parenthesized!(content in input);
        Ok(Pattern::Parenthesized {
            binding,
            patterns: parse_pattern_list(&content)?,
            kw_token: kw,
            token,
        })
    } else if input.peek(kw::brace) {
        // The keyword form of `{ pattern }`, for the one content a brace
        // group can hold that the bare form cannot express: a leading integer
        // literal, which reads as a repetition bound. Same role `paren(…)`
        // plays for `( … )`, which the bare form reads as a group.
        let _kw = input.parse::<kw::brace>()?;
        let content;
        let token = syn::parenthesized!(content in input);
        Ok(Pattern::Braced {
            binding,
            patterns: parse_pattern_list(&content)?,
            token: token::Brace { span: token.span },
        })
    } else if input.peek(token::Paren) {
        let content;
        let token = syn::parenthesized!(content in input);
        Ok(Pattern::Group {
            binding,
            alts: parse_group_content(&content)?,
            token,
        })
    } else {
        unreachable!("parse_atom calls this only at a delimiter")
    }
}

/// `recover(body, sync)` or `recover(body, sync, |e, at| …)`.
fn parse_recover(input: ParseStream, binding: Option<Ident>) -> Result<Pattern> {
    let kw_token = input.parse::<kw::recover>()?;
    let content;
    syn::parenthesized!(content in input);
    let body = content.parse()?;
    let _ = content.parse::<Token![,]>()?;
    let sync = content.parse()?;
    let make = if content.peek(Token![,]) {
        let _ = content.parse::<Token![,]>()?;
        Some(Box::new(content.parse::<syn::Expr>()?))
    } else {
        None
    };
    if !content.is_empty() {
        return Err(content.error(
            "expected `recover(rule, sync)` or `recover(rule, sync, |error, range| value)`",
        ));
    }
    Ok(Pattern::Recover {
        binding,
        body: Box::new(body),
        sync: Box::new(sync),
        make,
        kw_token,
    })
}

/// `if(condition)` or `if(condition, "message")`: a guard.
fn parse_guard(input: ParseStream, binding: Option<Ident>) -> Result<Pattern> {
    if binding.is_some() {
        return Err(input.error("A guard cannot be bound: it matches nothing."));
    }
    let kw_token = input.parse::<Token![if]>()?;
    let content;
    syn::parenthesized!(content in input);
    let cond: syn::Expr = content.parse()?;
    let message = if content.peek(Token![,]) {
        let _ = content.parse::<Token![,]>()?;
        Some(content.parse::<syn::LitStr>()?)
    } else {
        None
    };
    if !content.is_empty() {
        return Err(content.error("expected `if(condition)` or `if(condition, \"message\")`"));
    }
    Ok(Pattern::Guard {
        cond: Box::new(cond),
        message,
        kw_token,
    })
}

/// `peek(p)`, the positive lookahead.
fn parse_peek(input: ParseStream, binding: Option<Ident>) -> Result<Pattern> {
    let kw_token = input.parse::<kw::peek>()?;
    let content;
    syn::parenthesized!(content in input);
    let inner: Pattern = content.parse()?;
    // The value of a lookahead is bound outside it, `name:peek(p)`: one
    // spelling, and the same place as `name:recover(…)` and `name:until(…)`.
    reject_inner_binding(
        &inner,
        "bind the lookahead instead: write `name:peek(…)`, not `peek(name:…)`",
    )?;
    Ok(Pattern::Peek(Box::new(inner), binding, kw_token))
}

/// `not(p)`, the negative lookahead.
fn parse_not(input: ParseStream, binding: Option<Ident>) -> Result<Pattern> {
    if binding.is_some() {
        return Err(input.error("`not(…)` cannot be bound: it succeeds only when nothing matched"));
    }
    let kw_token = input.parse::<kw::not>()?;
    let content;
    syn::parenthesized!(content in input);
    let inner: Pattern = content.parse()?;
    reject_inner_binding(
        &inner,
        "a binding inside `not(…)` has no value: `not` succeeds only when nothing matched",
    )?;
    Ok(Pattern::Not(Box::new(inner), kw_token))
}

/// `until(t)`, the terminator possibly an alternation.
fn parse_until(input: ParseStream, binding: Option<Ident>) -> Result<Pattern> {
    let kw_token = input.parse::<kw::until>()?;
    let content;
    let token = syn::parenthesized!(content in input);
    // The terminator may be an alternation - `until(";" | frame_end)` -
    // which is a group; a single pattern stays a single pattern.
    let mut alts = parse_group_content(&content)?;
    let pattern = if alts.len() == 1 && alts[0].0.len() == 1 && alts[0].1.is_none() {
        alts.remove(0).0.remove(0)
    } else {
        Pattern::Group {
            binding: None,
            alts,
            token,
        }
    };
    let limit = if content.peek(Token![;]) {
        let _: Token![;] = content.parse()?;
        let name: Ident = content.parse()?;
        let kind = match name.to_string().as_str() {
            "max" => UntilKind::Max,
            "keep" => UntilKind::Keep,
            _ => {
                return Err(syn::Error::new(
                    name.span(),
                    "`until` takes one option, `max: n` or `keep: n`",
                ))
            }
        };
        let _: Token![:] = content.parse()?;
        let value: syn::Expr = content.parse()?;
        if !content.is_empty() {
            return Err(content.error("`until` takes one option, `max: n` or `keep: n`"));
        }
        if let syn::Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Int(n),
            ..
        }) = &value
        {
            if kind == UntilKind::Keep && n.base10_digits() == "0" {
                return Err(syn::Error::new(
                    n.span(),
                    "`keep: 0` keeps nothing: drop a field with `until(t; keep: 1)` and ignore its head (ADR 31)",
                ));
            }
        }
        Some(UntilLimit { kind, name, value })
    } else {
        None
    };
    Ok(Pattern::Until {
        binding,
        pattern: Box::new(pattern),
        limit,
        kw_token,
    })
}

/// Which option an `until` has (ADR 31).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UntilKind {
    /// `max: n`: more than `n` bytes before the terminator is no match.
    Max,
    /// `keep: n`: yields the first `n` bytes of what it skipped.
    Keep,
}

/// `; max: n` or `; keep: n` in an `until`.
#[derive(Debug, Clone)]
pub struct UntilLimit {
    pub kind: UntilKind,
    /// The option's name as written, for its span.
    pub name: Ident,
    /// `n`: an expression of type `usize`, evaluated where the `until` runs.
    pub value: syn::Expr,
}

/// `fold(p, init, step, …)` and `par_fold(p, init, step, merge)`.
fn parse_fold(input: ParseStream, binding: Option<Ident>) -> Result<Pattern> {
    let (kw_span, parallel) = if input.peek(kw::fold) {
        (input.parse::<kw::fold>()?.span, false)
    } else {
        (input.parse::<kw::par_fold>()?.span, true)
    };
    let content;
    syn::parenthesized!(content in input);
    let pattern = content.parse()?;
    let _ = content.parse::<Token![,]>()?;
    let init = Box::new(content.parse::<syn::Expr>()?);
    let _ = content.parse::<Token![,]>()?;
    let step = Box::new(content.parse::<syn::Expr>()?);
    let merge = if parallel {
        let _ = content.parse::<Token![,]>().map_err(|_| {
            content.error("`par_fold` takes a fourth argument, the merge: `par_fold(rule, init, step, merge)`")
        })?;
        Some(Box::new(content.parse::<syn::Expr>()?))
    } else {
        None
    };
    let FoldOptions {
        sep,
        min,
        max,
        dyn_min,
        dyn_max,
    } = parse_fold_options(&content, parallel)?;
    let min = min.unwrap_or(0);
    if let Some(m) = max {
        if min > m {
            return Err(syn::Error::new(
                kw_span,
                format!("this fold's `min = {min}` is above its `max = {m}`"),
            ));
        }
    }
    Ok(Pattern::Fold {
        binding,
        pattern: Box::new(pattern),
        init,
        step,
        merge,
        sep,
        min,
        max,
        computed: (dyn_min.is_some() || dyn_max.is_some()).then(|| {
            Box::new(FoldBounds {
                min: dyn_min,
                max: dyn_max,
            })
        }),
        kw_span,
    })
}

/// The named arguments of a fold after `step`, each at most once: `sep = p`,
/// and the bounds `min = n` and `max = n` - a literal, or an expression
/// computed when the fold runs (`dyn_min`, `dyn_max`).
struct FoldOptions {
    sep: Option<Box<Pattern>>,
    min: Option<usize>,
    max: Option<usize>,
    dyn_min: Option<syn::Expr>,
    dyn_max: Option<syn::Expr>,
}

/// [`FoldOptions`], read up to the end of the fold's parentheses.
fn parse_fold_options(content: ParseStream, parallel: bool) -> Result<FoldOptions> {
    let (mut sep, mut min, mut max) = (None, None, None);
    let (mut dyn_min, mut dyn_max) = (None, None);
    while content.peek(Token![,]) {
        let _ = content.parse::<Token![,]>()?;
        let name: Ident = content.parse().map_err(|e| {
            syn::Error::new(
                e.span(),
                "after `step`, a fold takes only the named arguments `sep = pattern`, \
                 `min = n` and `max = n`",
            )
        })?;
        if parallel {
            return Err(syn::Error::new(
                name.span(),
                "`par_fold` takes no `sep`, `min` or `max`: a frame is cut between items, \
                 which a separator or a count would have to cross",
            ));
        }
        let _ = content.parse::<Token![=]>()?;
        match name.to_string().as_str() {
            "sep" if sep.is_none() => sep = Some(Box::new(content.parse::<Pattern>()?)),
            "min" if min.is_none() && dyn_min.is_none() => match content.parse::<syn::Expr>()? {
                syn::Expr::Lit(syn::ExprLit {
                    lit: Lit::Int(lit), ..
                }) => min = Some(lit.base10_parse::<usize>()?),
                e => dyn_min = Some(e),
            },
            "max" if max.is_none() && dyn_max.is_none() => match content.parse::<syn::Expr>()? {
                syn::Expr::Lit(syn::ExprLit {
                    lit: Lit::Int(lit), ..
                }) => {
                    let n: usize = lit.base10_parse()?;
                    if n == 0 {
                        return Err(syn::Error::new(
                            lit.span(),
                            "`max = 0` matches nothing; a fold takes at least one item",
                        ));
                    }
                    max = Some(n);
                }
                e => dyn_max = Some(e),
            },
            "sep" | "min" | "max" => {
                return Err(syn::Error::new(
                    name.span(),
                    format!("`{name}` is given twice"),
                ));
            }
            _ => {
                return Err(syn::Error::new(
                    name.span(),
                    format!(
                        "unknown fold argument `{name}`: a fold takes `sep = pattern`, \
                         `min = n` and `max = n`"
                    ),
                ));
            }
        }
    }
    Ok(FoldOptions {
        sep,
        min,
        max,
        dyn_min,
        dyn_max,
    })
}

/// `fail` or `fail("message")`.
fn parse_fail(input: ParseStream, binding: Option<Ident>) -> Result<Pattern> {
    if binding.is_some() {
        return Err(input.error("Fail cannot be bound."));
    }
    let kw_token = input.parse::<kw::fail>()?;
    let message = if input.peek(token::Paren) {
        let content;
        syn::parenthesized!(content in input);
        if content.is_empty() {
            None
        } else {
            Some(content.parse()?)
        }
    } else {
        None
    };
    Ok(Pattern::Fail { message, kw_token })
}

/// A call of a rule or built-in, with its type arguments and arguments: `name<T>(…)`.
fn parse_rule_call(input: ParseStream, binding: Option<Ident>) -> Result<Pattern> {
    let rule_path = parse_path_no_args(input)?;

    let generics = if input.peek(Token![<]) {
        let _ = input.parse::<Token![<]>()?;
        let mut types = Vec::new();
        if !input.peek(Token![>]) {
            loop {
                types.push(input.parse::<Type>()?);
                if input.peek(Token![,]) {
                    let _ = input.parse::<Token![,]>()?;
                    if input.peek(Token![>]) {
                        break;
                    }
                } else {
                    break;
                }
            }
        }
        let _gt_token = input.parse::<Token![>]>()?;
        types
    } else {
        Vec::new()
    };

    let args = if !generics.is_empty() {
        if input.peek(token::Paren) {
            parse_args(input)?
        } else {
            Vec::new()
        }
    } else if input.peek(token::Paren) {
        // Simplified Disambiguation logic:
        // 1. `name = value` -> Always allowed (Arguments).
        // 2. Built-in rules -> Always allowed (Arguments).
        // 3. Positional args for user rules -> DISALLOWED (defaults to empty args -> Group).

        let fork = input.fork();
        let content;
        syn::parenthesized!(content in fork);
        let has_named_arg = content.peek(Ident) && content.peek2(Token![=]);

        let is_simple_ident = rule_path.segments.len() == 1 && rule_path.leading_colon.is_none();
        let ident_str = if is_simple_ident {
            rule_path.segments[0].ident.to_string()
        } else {
            String::new()
        };
        // Which builtins may take positional arguments is a hard-coded
        // list, because parsing happens before the backend is known
        // (`parse_grammar` is generic over `B`, `syn::parse2` is not).
        // The general fix is an arity on `BuiltIn` and disambiguation
        // from the backend's own list - see `feature-requests.md` §1.
        // Until then a builtin with an argument is added here.
        let is_builtin = is_simple_ident
            && (ident_str == "separated"
                || ident_str == "repeated"
                || ident_str == "intern"
                || ident_str == "text"
                || ident_str == "bytes"
                || ident_str == "dec");

        // Note: `is_scoped` (e.g. `foo::bar(...)`) is NO LONGER a heuristic for args.
        // Explicitly: only built-ins or named args or templates allowed.

        // 4. A value in scope as an operand: `inner(m)`, `sum(n, k + 1)`
        //    - an argument list, whatever else it could be (ADR 26 D2).
        if has_named_arg || is_builtin || mentions_value(&content) {
            parse_args(input)?
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };

    Ok(Pattern::RuleCall {
        binding,
        rule_path,
        generics,
        args,
    })
}

fn parse_args(input: ParseStream) -> Result<Vec<Argument>> {
    let mut args = Vec::new();
    if input.peek(token::Paren) {
        let content;
        syn::parenthesized!(content in input);
        while !content.is_empty() {
            args.push(content.parse()?);
            if content.peek(Token![,]) {
                let _ = content.parse::<Token![,]>()?;
            }
        }
    }
    Ok(args)
}

fn parse_pattern_list(input: ParseStream) -> Result<Vec<Pattern>> {
    let mut list = Vec::new();
    let outer = scope::mark();
    while !input.is_empty() {
        let p: Pattern = input.parse()?;
        scope::bind(&p);
        list.push(p);
    }
    scope::reset(outer);
    Ok(list)
}

fn parse_group_content(input: ParseStream) -> Result<Vec<GroupAlternative>> {
    let mut alts = Vec::new();
    let outer = scope::mark();
    loop {
        scope::reset(outer);
        let mut seq = Vec::new();
        while !input.is_empty()
            && !input.peek(Token![|])
            && !input.peek(Token![#])
            && !input.peek(Token![->])
            && !input.peek(Token![;])
        {
            let p: Pattern = input.parse()?;
            scope::bind(&p);
            seq.push(p);
        }

        let action = if input.peek(Token![->]) {
            let _: Token![->] = input.parse()?;
            let content;
            syn::braced!(content in input);
            Some(content.parse()?)
        } else {
            None
        };

        let label = if input.peek(Token![#]) && input.peek2(syn::LitStr) {
            let _: Token![#] = input.parse()?;
            let lit: syn::LitStr = input.parse()?;
            Some(lit.value())
        } else {
            None
        };

        alts.push((seq, action, label));
        scope::reset(outer);
        if input.peek(Token![|]) {
            let _: Token![|] = input.parse()?;
        } else {
            break;
        }
    }
    Ok(alts)
}
