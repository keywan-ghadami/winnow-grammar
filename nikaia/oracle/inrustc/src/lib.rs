//! `dump!()` - for each file named in `$ORACLE_LIST` (one path a line), each
//! of its `grammar! { }` expanded by the macro's generator, written to
//! `$ORACLE_OUT/N.txt` (N the line of the file in the list) in the oracle's
//! form: `=== I` and the tokens, or `=== I error: message`; and the
//! verdicts of the reader and the checks alone to `$ORACLE_OUT/N.check.txt`
//! (`=== I`, then `error: message` where one fails), as `oracle check`
//! writes them. Expands to nothing.

#![allow(clippy::all)]

use proc_macro2::{TokenStream, TokenTree};
use winnow_grammar_model::Backend;
use winnow_grammar_model::BuiltIn;
use winnow_grammar_model::parse_grammar;

#[path = "../../../../winnow-grammar-macros/src/codegen/mod.rs"]
#[allow(dead_code, unused_imports, unused_variables)]
mod codegen;

include!(concat!(env!("OUT_DIR"), "/backend.rs"));

fn collect(ts: TokenStream, out: &mut Vec<TokenStream>) {
    let tokens: Vec<TokenTree> = ts.into_iter().collect();
    let mut i = 0;
    while i < tokens.len() {
        if let TokenTree::Ident(id) = &tokens[i] {
            if id == "grammar" && i + 2 < tokens.len() {
                if let (TokenTree::Punct(p), TokenTree::Group(g)) = (&tokens[i + 1], &tokens[i + 2]) {
                    if p.as_char() == '!' {
                        out.push(g.stream());
                        i += 3;
                        continue;
                    }
                }
            }
        }
        if let TokenTree::Group(g) = &tokens[i] {
            collect(g.stream(), out);
        }
        i += 1;
    }
}

#[proc_macro]
pub fn dump(_: proc_macro::TokenStream) -> proc_macro::TokenStream {
    let list = std::env::var("ORACLE_LIST").expect("ORACLE_LIST");
    let out = std::env::var("ORACLE_OUT").expect("ORACLE_OUT");
    for (n, file) in std::fs::read_to_string(list).unwrap().lines().enumerate() {
        let text = std::fs::read_to_string(file).unwrap();
        // Read by rustc: the tokens carry rustc's spans, and the generator's
        // output is a compiler token stream.
        let ts: TokenStream = text.parse().expect("the file is Rust");
        let mut blocks = Vec::new();
        collect(ts, &mut blocks);
        let mut text = String::new();
        let mut check = String::new();
        for (i, block) in blocks.into_iter().enumerate() {
            check.push_str(&format!("=== {i}\n"));
            if let Err(e) = parse_grammar::<WinnowBackend>(block.clone()) {
                check.push_str(&format!("error: {e}\n"));
            }
            match parse_grammar::<WinnowBackend>(block)
                .map_err(|e| e.to_string())
                .and_then(|g| codegen::generate_rust(g).map_err(|e| e.to_string()))
            {
                Ok(ts) => text.push_str(&format!("=== {i}\n{ts}\n")),
                Err(e) => text.push_str(&format!("=== {i} error: {e}\n")),
            }
        }
        std::fs::write(format!("{out}/{n}.txt"), text).unwrap();
        std::fs::write(format!("{out}/{n}.check.txt"), check).unwrap();
    }
    proc_macro::TokenStream::new()
}
