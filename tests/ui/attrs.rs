//! An attribute nothing reads is a mistake, not a decoration: a typo in
//! `#[frame]` would otherwise leave a rule quietly not a frame.

use winnow_grammar::grammar;

grammar! {
    grammar Typo {
        #[frmae(boundary = "\n")]
        pub ROW -> usize = d:digit1 "\n" -> { d.len() }
    }
}

grammar! {
    grammar Decoration {
        #[allow(dead_code)]
        pub A -> usize = d:digit1 -> { d.len() }
    }
}

// The declaration routes to `ExternRule` even behind an attribute, so the
// attribute check reaches it too.
grammar! {
    grammar OnExtern {
        #[frmae(boundary = "\n")]
        extern rule outside -> usize;

        pub B -> usize = d:digit1 -> { d.len() }
    }
}

// `#[depth]` asks for entries that take the limit; it has none itself.
grammar! {
    grammar DepthArgument {
        #[depth(64)]
        pub C -> usize = "(" n:C ")" -> { n + 1 } | "x" -> { 0 }
    }
}

grammar! {
    grammar DepthOnTemplate {
        pub D -> usize = n:TWICE(p=E) -> { n }
        E -> usize = "x" -> { 1 }
        #[depth]
        TWICE(p: Rule) -> usize = a:p b:p -> { a + b }
    }
}

fn main() {}
