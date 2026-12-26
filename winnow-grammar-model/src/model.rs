use crate::{analysis, parser};
use proc_macro2::{Ident, TokenStream};
use syn::spanned::Spanned;

pub mod backend;

#[derive(Debug, Clone)]
pub struct GrammarDefinition {
    pub name: Ident,
    pub rules: Vec<Rule>,
    pub extern_rules: Vec<ExternRule>,
    /// `state T;` - the state type this grammar's rules require (ADR 20).
    /// `None` keeps them generic over any state, which is what a grammar that
    /// does not declare one has always been.
    pub state: Option<syn::Type>,
    /// `interner I;` - the interner `ident` and `intern(…)` use (ADR 22).
    /// `None` means the one in the context, with its lookup cache.
    pub interner: Option<syn::Type>,
    /// `input bytes;` - what the rules read (ADR 25). [`InputKind::Text`],
    /// what every grammar that does not say otherwise has always read.
    pub input: InputKind,
    /// `collect L;` - the collection every bound repetition (`x*`, `x+`,
    /// `x{n,m}`) collects into, as `L<T>` for elements of type `T`; `L`
    /// implements `winnow_grammar::Collect<T>`. `None` is
    /// `::std::vec::Vec`, what every grammar that does not say otherwise has
    /// always collected into.
    pub collect: Option<syn::Path>,
    pub imports: Vec<ImportedGrammar>,
    pub uses: Vec<syn::ItemUse>,
}

/// What a grammar's rules read - ADR 25.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum InputKind {
    /// `&str`: text already proved to be UTF-8.
    #[default]
    Text,
    /// `&[u8]`, declared with `input bytes;`: only what becomes text is
    /// checked, where it becomes text.
    Bytes,
}

#[derive(Debug, Clone)]
pub struct ExternRule {
    pub name: Ident,
    pub generics: syn::Generics,
    pub params: Vec<RuleParameter>,
    pub return_type: syn::Type,
    pub attrs: Vec<syn::Attribute>,
}

#[derive(Debug, Clone)]
pub struct ImportedGrammar {
    pub path: syn::Path,
    pub alias: Ident,
}

#[derive(Debug, Clone)]
pub struct Rule {
    pub name: Ident,
    pub generics: syn::Generics,
    pub params: Vec<RuleParameter>,
    pub return_type: syn::Type,
    pub return_type_kind: analysis::ReturnTypeKind,
    /// `# "…"` on the rule itself: the expectation a failure at the rule's own
    /// starting position reports, instead of everything its alternatives could
    /// have started with.
    pub label: Option<String>,
    pub variants: Vec<RuleVariant>,
    /// The visibility written before the rule (`pub`, `pub(crate)`, …),
    /// given to every function generated for it.
    pub vis: syn::Visibility,
    pub is_lexical: bool,
    pub attrs: Vec<syn::Attribute>,
}

#[derive(Debug, Clone)]
pub struct RuleParameter {
    pub name: Ident,
    pub ty: Option<syn::Type>,
}

#[derive(Debug, Clone)]
pub struct RuleVariant {
    pub pattern: Vec<ModelPattern>,
    pub action: TokenStream,
    pub label: Option<String>,
    pub with_span: bool,
    pub is_explicit: bool,
}

#[derive(Debug, Clone)]
pub enum ModelPattern {
    Cut(proc_macro2::Span),
    Lit {
        binding: Option<Ident>,
        lit: syn::Lit,
    },
    RuleCall {
        binding: Option<Ident>,
        rule_path: syn::Path,
        generics: Vec<syn::Type>,
        args: Vec<Argument>,
    },
    Group {
        binding: Option<Ident>,
        alts: Vec<(Vec<ModelPattern>, Option<TokenStream>, Option<String>)>,
        span: proc_macro2::Span,
    },
    Bracketed(Vec<ModelPattern>, proc_macro2::Span),
    Braced(Vec<ModelPattern>, proc_macro2::Span),
    Parenthesized(Vec<ModelPattern>, proc_macro2::Span),
    Optional(Box<ModelPattern>, proc_macro2::Span),
    Repeat(Box<ModelPattern>, proc_macro2::Span),
    Plus(Box<ModelPattern>, proc_macro2::Span),
    /// `p{n}` / `p{n,}` / `p{n,m}` - a repetition with explicit bounds. `max`
    /// is `None` for an open upper bound; `min == 0` makes it nullable.
    Bounded {
        pattern: Box<ModelPattern>,
        min: usize,
        max: Option<usize>,
        /// Computed bounds (ADR 26 D3); `min` and `max` are then 0 and open.
        dynamic: Option<Box<parser::DynBounds>>,
        span: proc_macro2::Span,
    },
    SpanBinding(Box<ModelPattern>, Ident, proc_macro2::Span),
    Recover {
        binding: Option<Ident>,
        body: Box<ModelPattern>,
        sync: Box<ModelPattern>,
        /// What a failed `body`'s value is, `|e, at| …`; without it the
        /// construct yields an `Option`.
        make: Option<Box<syn::Expr>>,
        span: proc_macro2::Span,
    },
    /// `peek(p)`, and `name:peek(p)`, which binds what `p` matched without
    /// consuming it.
    Peek(Box<ModelPattern>, Option<Ident>, proc_macro2::Span),
    Not(Box<ModelPattern>, proc_macro2::Span),
    Until {
        binding: Option<Ident>,
        pattern: Box<ModelPattern>,
        /// `; max: n` or `; keep: n` (ADR 31).
        limit: Option<parser::UntilLimit>,
        span: proc_macro2::Span,
    },
    Count {
        binding: Option<Ident>,
        pattern: Box<ModelPattern>,
        span: proc_macro2::Span,
    },
    /// `fold(pattern, init, step)` - a repetition that threads an accumulator
    /// instead of collecting into a `Vec`.
    Fold {
        binding: Option<Ident>,
        pattern: Box<ModelPattern>,
        // Boxed for the same reason as in `parser::Pattern::Fold`: two inline
        // `syn::Expr` would quadruple this enum's size.
        init: Box<syn::Expr>,
        step: Box<syn::Expr>,
        /// `par_fold`'s merge, `None` for a plain `fold`. See [`crate::frame`].
        merge: Option<Box<syn::Expr>>,
        /// `sep = p`: matched between two items, its value dropped.
        sep: Option<Box<ModelPattern>>,
        /// `min = n`: the fewest items (default 0).
        min: usize,
        /// `max = n`: the most items (default unbounded).
        max: Option<usize>,
        /// `min = expr` / `max = expr`: the computed sides; see
        /// `parser::Pattern::Fold`.
        computed: Option<Box<crate::parser::FoldBounds>>,
        span: proc_macro2::Span,
    },
    LexicalScope(Box<ModelPattern>, proc_macro2::Span),
    SpacedScope(Box<ModelPattern>, proc_macro2::Span),
    Fail {
        message: Option<syn::Lit>,
        span: proc_macro2::Span,
    },
    /// `if(cond)`: matches nothing, where `cond` holds (ADR 26 D4). To the
    /// analyses it is the empty pattern.
    Guard {
        cond: Box<syn::Expr>,
        message: Option<String>,
        span: proc_macro2::Span,
    },
}

impl ModelPattern {
    pub fn span(&self) -> proc_macro2::Span {
        match self {
            ModelPattern::Cut(s) => *s,
            ModelPattern::Lit { lit, .. } => lit.span(),
            ModelPattern::RuleCall { rule_path, .. } => {
                use syn::spanned::Spanned;
                rule_path.span()
            }
            ModelPattern::Group { span, .. } => *span,
            ModelPattern::Bracketed(_, s) => *s,
            ModelPattern::Braced(_, s) => *s,
            ModelPattern::Parenthesized(_, s) => *s,
            ModelPattern::Optional(_, s) => *s,
            ModelPattern::Repeat(_, s) => *s,
            ModelPattern::Plus(_, s) => *s,
            ModelPattern::Bounded { span, .. } => *span,
            ModelPattern::SpanBinding(_, _, s) => *s,
            ModelPattern::Recover { span, .. } => *span,
            ModelPattern::Peek(_, _, s) => *s,
            ModelPattern::Not(_, s) => *s,
            ModelPattern::Until { span, .. } => *span,
            ModelPattern::Count { span, .. } => *span,
            ModelPattern::Fold { span, .. } => *span,
            ModelPattern::LexicalScope(_, s) => *s,
            ModelPattern::SpacedScope(_, s) => *s,
            ModelPattern::Fail { span, .. } => *span,
            ModelPattern::Guard { span, .. } => *span,
        }
    }
}

#[derive(Debug, Clone)]
pub enum Argument {
    Positional(ModelPattern),
    Named(Ident, ModelPattern),
    /// A Rust expression over the values in scope (ADR 26 D2).
    Value(Option<Ident>, Box<syn::Expr>),
}

impl Argument {
    /// The pattern this argument is, unless it is a value.
    pub fn pattern(&self) -> Option<&ModelPattern> {
        match self {
            Argument::Positional(p) | Argument::Named(_, p) => Some(p),
            Argument::Value(..) => None,
        }
    }
}

impl From<parser::GrammarDefinition> for GrammarDefinition {
    fn from(p: parser::GrammarDefinition) -> Self {
        let mut uses = p.uses;
        if let Some(inherits) = p.inherits {
            // Deprecation warning could be emitted here if we had a way to report it
            // For now, we just map it to a use super::*; for compatibility
            let name = inherits.name;
            let item_use: syn::ItemUse = syn::parse_quote!(use super::#name::*;);
            uses.insert(0, item_use);
        }
        GrammarDefinition {
            name: p.name,
            rules: p.rules.into_iter().map(Into::into).collect(),
            extern_rules: p.extern_rules.into_iter().map(Into::into).collect(),
            imports: p.imports.into_iter().map(Into::into).collect(),
            uses,
            state: p.state,
            interner: p.interner,
            input: p.input,
            collect: p.collect,
        }
    }
}

impl From<parser::ExternRule> for ExternRule {
    fn from(p: parser::ExternRule) -> Self {
        ExternRule {
            name: p.name,
            generics: p.generics,
            params: p.params.into_iter().map(Into::into).collect(),
            return_type: p.return_type,
            attrs: p.attrs,
        }
    }
}

impl From<parser::ImportedGrammar> for ImportedGrammar {
    fn from(p: parser::ImportedGrammar) -> Self {
        ImportedGrammar {
            path: p.path,
            alias: p.alias,
        }
    }
}

impl From<parser::Rule> for Rule {
    fn from(p: parser::Rule) -> Self {
        let is_lexical = p
            .name
            .to_string()
            .chars()
            .next()
            .is_some_and(char::is_uppercase);
        let return_type_kind = analysis::determine_return_type_kind(&p.return_type);
        Rule {
            name: p.name,
            generics: p.generics,
            params: p.params.into_iter().map(Into::into).collect(),
            return_type: p.return_type,
            return_type_kind,
            label: p.label,
            variants: p.variants.into_iter().map(Into::into).collect(),
            vis: p.vis,
            is_lexical,
            attrs: p.attrs,
        }
    }
}

impl From<parser::RuleParameter> for RuleParameter {
    fn from(p: parser::RuleParameter) -> Self {
        RuleParameter {
            name: p.name,
            ty: p.ty,
        }
    }
}

impl From<parser::RuleVariant> for RuleVariant {
    fn from(p: parser::RuleVariant) -> Self {
        RuleVariant {
            pattern: p.pattern.into_iter().map(Into::into).collect(),
            action: p.action,
            label: p.label,
            with_span: p.with_span,
            is_explicit: p.is_explicit,
        }
    }
}

impl From<parser::Pattern> for ModelPattern {
    fn from(p: parser::Pattern) -> Self {
        match p {
            parser::Pattern::Cut(token) => ModelPattern::Cut(token.span()), // FatArrow has .span()
            parser::Pattern::Lit { binding, lit } => ModelPattern::Lit { binding, lit },
            parser::Pattern::RuleCall {
                binding,
                rule_path,
                generics,
                args,
            } => ModelPattern::RuleCall {
                binding,
                rule_path,
                generics,
                args: args.into_iter().map(Into::into).collect(),
            },
            parser::Pattern::Group { .. }
            | parser::Pattern::Bracketed { .. }
            | parser::Pattern::Braced { .. }
            | parser::Pattern::Parenthesized { .. } => Self::from_nested(p),
            parser::Pattern::Optional(p, token) => {
                ModelPattern::Optional(Box::new((*p).into()), token.span)
            } // Question has .span (field)
            parser::Pattern::Repeat(p, token) => {
                ModelPattern::Repeat(Box::new((*p).into()), token.span)
            } // Star has .span (field)
            parser::Pattern::Plus(p, token) => {
                ModelPattern::Plus(Box::new((*p).into()), token.span)
            } // Plus has .span (field)
            parser::Pattern::Bounded {
                pattern,
                min,
                max,
                dynamic,
                token,
            } => ModelPattern::Bounded {
                pattern: Box::new((*pattern).into()),
                min,
                max,
                dynamic,
                span: token.span.join(),
            },
            parser::Pattern::SpanBinding(p, id, token) => {
                ModelPattern::SpanBinding(Box::new((*p).into()), id, token.span)
                // At has .span (field)
            }
            parser::Pattern::Recover { .. }
            | parser::Pattern::Peek(..)
            | parser::Pattern::Not(..)
            | parser::Pattern::Until { .. }
            | parser::Pattern::Fold { .. }
            | parser::Pattern::Count { .. }
            | parser::Pattern::LexicalScope(..)
            | parser::Pattern::SpacedScope(..)
            | parser::Pattern::Fail { .. }
            | parser::Pattern::Guard { .. } => Self::from_keyword(p),
        }
    }
}

impl ModelPattern {
    /// Converts the patterns that hold a nested sequence: groups and
    /// bracket, brace or parenthesis blocks.
    fn from_nested(p: parser::Pattern) -> Self {
        match p {
            parser::Pattern::Group {
                binding,
                alts,
                token,
            } => ModelPattern::Group {
                binding,
                alts: alts
                    .into_iter()
                    .map(|(seq, action, label)| {
                        (seq.into_iter().map(Into::into).collect(), action, label)
                    })
                    .collect(),
                span: token.span.join(), // Paren has .span: DelimSpan which has .join() -> Span
            },
            parser::Pattern::Bracketed {
                binding: _,
                patterns,
                token,
            } => {
                // Ignoring binding for Bracketed as not supported in ModelPattern yet
                ModelPattern::Bracketed(
                    patterns.into_iter().map(Into::into).collect(),
                    token.span.join(),
                )
            }
            parser::Pattern::Braced {
                binding: _,
                patterns,
                token,
            } => {
                // Ignoring binding for Braced as not supported in ModelPattern yet
                ModelPattern::Braced(
                    patterns.into_iter().map(Into::into).collect(),
                    token.span.join(),
                )
            }
            parser::Pattern::Parenthesized {
                binding: _,
                patterns,
                kw_token: _,
                token,
            } => {
                // Ignoring binding for Parenthesized as not supported in ModelPattern yet
                ModelPattern::Parenthesized(
                    patterns.into_iter().map(Into::into).collect(),
                    token.span.join(),
                )
            }
            _ => unreachable!("from_nested called on a non-nested pattern"),
        }
    }

    /// Converts the keyword constructs (`recover`, `peek`, `not`, `until`,
    /// `fold`, `count`, `lex`, `spaced`, `fail`, `guard`).
    fn from_keyword(p: parser::Pattern) -> Self {
        match p {
            parser::Pattern::Recover {
                binding,
                body,
                sync,
                make,
                kw_token,
            } => ModelPattern::Recover {
                binding,
                body: Box::new((*body).into()),
                sync: Box::new((*sync).into()),
                make,
                span: kw_token.span(), // Custom Keyword has .span()
            },
            parser::Pattern::Peek(p, binding, token) => {
                ModelPattern::Peek(Box::new((*p).into()), binding, token.span())
            } // Custom Keyword has .span()
            parser::Pattern::Not(p, token) => {
                ModelPattern::Not(Box::new((*p).into()), token.span())
            } // Custom Keyword has .span()
            parser::Pattern::Until {
                binding,
                pattern,
                limit,
                kw_token,
            } => ModelPattern::Until {
                binding,
                pattern: Box::new((*pattern).into()),
                limit,
                span: kw_token.span(), // Custom Keyword has .span()
            },
            parser::Pattern::Fold {
                binding,
                pattern,
                init,
                step,
                merge,
                sep,
                min,
                max,
                computed,
                kw_span,
            } => ModelPattern::Fold {
                binding,
                pattern: Box::new((*pattern).into()),
                init,
                step,
                merge,
                sep: sep.map(|s| Box::new((*s).into())),
                min,
                max,
                computed,
                span: kw_span,
            },
            parser::Pattern::Count {
                binding,
                pattern,
                kw_token,
            } => ModelPattern::Count {
                binding,
                pattern: Box::new((*pattern).into()),
                span: kw_token.span(),
            },
            parser::Pattern::LexicalScope(pattern, kw_token) => {
                ModelPattern::LexicalScope(Box::new((*pattern).into()), kw_token.span())
            }
            parser::Pattern::SpacedScope(pattern, kw_token) => {
                ModelPattern::SpacedScope(Box::new((*pattern).into()), kw_token.span())
            }
            parser::Pattern::Fail { message, kw_token } => ModelPattern::Fail {
                message,
                span: kw_token.span(),
            },
            parser::Pattern::Guard {
                cond,
                message,
                kw_token,
            } => ModelPattern::Guard {
                cond,
                message: message.map(|m| m.value()),
                span: kw_token.span,
            },
            _ => unreachable!("from_keyword called on a non-keyword pattern"),
        }
    }
}

impl From<parser::Argument> for Argument {
    fn from(p: parser::Argument) -> Self {
        match p {
            parser::Argument::Positional(p) => Argument::Positional(p.into()),
            parser::Argument::Named(n, p) => Argument::Named(n, p.into()),
            parser::Argument::Value(n, e) => Argument::Value(n, e),
        }
    }
}
