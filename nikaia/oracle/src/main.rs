//! `oracle expand FILE.rs` - for each `grammar! { }` of FILE, what the macro
//! writes (its tokens, one grammar per block, headed `=== N`), or the error
//! it reports (`=== N error: message`).
//!
//! `oracle check FILE.rs` - for each `grammar! { }` of FILE, `=== N`, then
//! `error: message` where reading or checking it fails (no generation).
//!
//! `oracle compare FILE.rs OURS` - OURS holds the same blocks as Nikaia's
//! port wrote them; both sides are read as Rust tokens and compared. Prints
//! one line per grammar, `same` or the first place they part.

#![allow(clippy::all)]

use proc_macro2::TokenStream;
use winnow_grammar_model::Backend;
use winnow_grammar_model::BuiltIn;
use winnow_grammar_model::parse_grammar;

#[path = "../../../winnow-grammar-macros/src/codegen/mod.rs"]
#[allow(dead_code, unused_imports, unused_variables)]
mod codegen;

include!(concat!(env!("OUT_DIR"), "/backend.rs"));

/// The text of each `grammar! { ... }` of a Rust file: the tokens inside the
/// macro's braces.
fn blocks(text: &str) -> Vec<TokenStream> {
    let ts: TokenStream = text.parse().expect("the file is Rust");
    let mut out = Vec::new();
    collect(ts, &mut out);
    out
}

fn collect(ts: TokenStream, out: &mut Vec<TokenStream>) {
    use proc_macro2::TokenTree;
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

fn expand(block: TokenStream) -> Result<TokenStream, String> {
    let parsed = parse_grammar::<WinnowBackend>(block).map_err(|e| e.to_string())?;
    codegen::generate_rust(parsed).map_err(|e| e.to_string())
}

/// One grammar's result as a line of tokens, or `error: message`.
fn render(r: &Result<TokenStream, String>) -> String {
    match r {
        Ok(ts) => ts.to_string(),
        Err(e) => format!("error: {e}"),
    }
}

/// OURS split at its `=== N` heads.
fn ours(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in text.lines() {
        if line.starts_with("=== ") {
            let head = line[4..].splitn(2, ' ').nth(1).unwrap_or("").to_string();
            out.push(head);
            out.last_mut().unwrap().push('\n');
        } else if let Some(last) = out.last_mut() {
            last.push_str(line);
            last.push('\n');
        }
    }
    out.into_iter()
        .map(|s| {
            let s = s.trim().to_string();
            if s.starts_with("error:") {
                s.lines().next().unwrap_or("").to_string()
            } else {
                match s.parse::<TokenStream>() {
                    Ok(ts) => ts.to_string(),
                    Err(e) => format!("(not Rust tokens: {e})"),
                }
            }
        })
        .collect()
}

fn first_difference(a: &str, b: &str) -> String {
    let at = a
        .char_indices()
        .zip(b.chars())
        .find(|((_, x), y)| x != y)
        .map(|((i, _), _)| i)
        .unwrap_or(a.len().min(b.len()));
    let from = a[..at].char_indices().rev().nth(80).map(|(i, _)| i).unwrap_or(0);
    let cut = |s: &str| -> String { s.get(from..).unwrap_or("").chars().take(220).collect() };
    format!("\n    macro: {}\n    ours:  {}", cut(a), cut(b))
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() > 3 && args[1] == "diff" {
        // Two files of `=== N` blocks, compared block by block as tokens.
        let a = ours(&std::fs::read_to_string(&args[2]).unwrap());
        let b = ours(&std::fs::read_to_string(&args[3]).unwrap());
        for i in 0..a.len().max(b.len()) {
            let x = a.get(i).cloned().unwrap_or_else(|| "(missing)".into());
            let y = b.get(i).cloned().unwrap_or_else(|| "(missing)".into());
            if x == y {
                println!("#{i}: same");
            } else {
                println!("#{i}: differs{}", first_difference(&x, &y));
            }
        }
        return;
    }
    let file = &args[2];
    let text = std::fs::read_to_string(file).unwrap();
    if args[1] == "check" {
        // Only the reader and the checks: the verdict and message of
        // `parse_grammar`, no generation.
        for (i, block) in blocks(&text).into_iter().enumerate() {
            println!("=== {i}");
            if let Err(e) = parse_grammar::<WinnowBackend>(block) {
                println!("error: {e}");
            }
        }
        return;
    }
    let results: Vec<_> = blocks(&text).into_iter().map(expand).collect();
    match args[1].as_str() {
        "expand" => {
            for (i, r) in results.iter().enumerate() {
                match r {
                    Ok(ts) => println!("=== {i}\n{ts}"),
                    Err(e) => println!("=== {i} error: {e}"),
                }
            }
        }
        "compare" => {
            let theirs = ours(&std::fs::read_to_string(&args[3]).unwrap());
            for (i, r) in results.iter().enumerate() {
                let want = render(r);
                let got = theirs.get(i).cloned().unwrap_or_else(|| "(missing)".into());
                if want == got {
                    println!("{file} #{i}: same");
                } else {
                    println!("{file} #{i}: differs{}", first_difference(&want, &got));
                }
            }
        }
        "show" => {
            // The grammar as the reader read it, written back
            // (`parser::GrammarDefinition`'s `ToTokens`).
            for (i, block) in blocks(&text).into_iter().enumerate() {
                match syn::parse2::<winnow_grammar_model::parser::GrammarDefinition>(block) {
                    Ok(g) => {
                        use quote::ToTokens;
                        println!("=== {i}\n{}", g.to_token_stream());
                    }
                    Err(e) => println!("=== {i} error: {e}"),
                }
            }
        }
        _ => eprintln!("usage: oracle expand|check|show FILE.rs | oracle compare FILE.rs OURS | oracle diff A B"),
    }
}
