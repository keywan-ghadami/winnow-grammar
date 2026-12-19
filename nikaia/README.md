# winnow-grammar, written in Nikaia (experiment)

The `grammar!` macro of this crate (its reader, checks and code generator)
ported file by file to [Nikaia](https://github.com/Nikaia-Foundation/Nikaia).
For every grammar of the crate, the port writes the same Rust as the macro,
token for token, and refuses the same grammars with the same message. The
crate's tests, benches and examples, with each `grammar!` replaced by the
Rust the port wrote, build and pass as they do with the macro.

**Only the macro half is here.** The runtime the generated parsers call
(`winnow-grammar-rt/`: errors, interner, the scans, streams and the thread pool; about
12,400 lines) is still Rust. It moves to Nikaia inside Nikaia's `nikaia-std`
(Nikaia-Foundation/Nikaia#3931, owner's decision 2026-12-16).

| Rust crate | here |
| :--- | :--- |
| `winnow-grammar-model/src/parser.rs` (the DSL, read through `syn`) | `src/parser.nika`, over the tokens of `src/rust.nika` |
| `winnow-grammar-model/src/model.rs`, `model/backend.rs` | `src/model.nika`, `src/builtins.nika` |
| `analysis.rs`, `first_bytes.rs`, `frame.rs`, `stream.rs`, `validator.rs` | `src/analysis.nika`, `first_bytes.nika`, `frame.nika`, `streams.nika`, `validator.nika` |
| `winnow-grammar-macros/src/codegen/{mod,rule,expr,variants,edge,fixed,stream}.rs` | `src/codegen.nika`, `codegen_rule.nika`, `codegen_expr.nika`, `codegen_variants.nika`, `codegen_edge.nika`, `codegen_fixed.nika`, `codegen_stream.nika` |
| `quote!`, `syn`'s printing, `proc_macro`'s `to_string` | `q`, `ty_toks`, `expr_toks`, `display`, `rustc_display` in `src/codegen.nika` |

The port has about 15,000 lines of Nikaia, against about 14,500 lines of
Rust in the files it replaces.

## Running it

Build Nikaia's compiler (`cargo build --release -p nikaia` in a Nikaia
checkout of `develop`, from 3c0fa5fdc on), then in this directory:

```sh
nikaia run -- expand ../tests/values_test.rs     # each grammar! of the file as the Rust it expands to
nikaia run -- check  examples/recursion.grammar  # each grammar! read and checked: the macro's error, or nothing
nikaia run -- show   examples/calc.grammar       # each grammar! as the reader read it, written back
nikaia run -- transplant ../tests/args.rs        # the file with each grammar! replaced by its expansion
nikaia test                                      # tests/: show, check and expand on the examples
./compare.sh                                     # every grammar! of the crate, port against macro
./transplant.sh                                  # the crate's tests on the port's Rust
```

```text
$ nikaia run -- check examples/recursion.grammar
=== 0
error: Indirect left recursion detected (unsupported): a -> b -> a
```

## How it is checked

**`compare.sh`** takes every file of `tests/`, `tests/ui/`, `benches/` and
`examples/` that holds a `grammar!`: 120 files with 291 grammars. 63 of
them are in `tests/ui`, and the macro refuses 54 of those. For each grammar
it compares:

* **`expand`**: the port's Rust against the macro's, read as tokens. A grammar
  the macro refuses must be refused with the same message.
* **`check`**: the verdict of the reader and the checks alone.

The macro's side is the crate's own generator, run inside rustc as a proc
macro (`oracle/inrustc`). That matters where the generator turns tokens into
text: a guard without a message shows its condition, and rustc prints that
as `` `super :: plain(x, flow)` ``, which no program outside rustc does.
`oracle/` holds the same generator outside rustc, for a quick look at one
file (`oracle expand FILE.rs`).

Result: **291 of 291 grammars the same, 120 of 120 files the same in
`check`**.

**`transplant.sh`** copies the crate and replaces each `grammar!` in its
tests, benches and examples with the port's Rust. A grammar the macro
refuses becomes the `compile_error!` the macro writes. It then runs
`cargo test --features rayon` on the copy. The copy is built in edition
2024, the edition of the macro crate. The tokens the macro writes carry that
edition (`Span::mixed_site()`), and with it the lifetimes their
`impl Parser` results capture. The same tokens in a 2021 file would capture
none (`ref_param_test`, E0700).

Result: **604 passed, 0 failed, 38 ignored**, the same as the crate with
the macro. The 8 benches also build (`cargo bench --no-run`).

## What the port does not carry

* **Spans.** The port's tokens have no source positions. Where the macro
  reports an error at a place in the grammar, the port reports the same
  message without the place. `transplant` writes a refused grammar as a
  `compile_error!` without the macro's span.
* **Hygiene.** The macro's `Span::mixed_site()` identifiers are plain names
  once written into a file. No test of the crate tells the two apart.
* **Unusual characters in literals.** `escape_debug` covers the controls, the
  C1 block and the soft hyphen. Other characters Rust counts as not printable
  (`char::escape_debug` uses a full table) are written as they are. None
  occurs in the crate's grammars.

## The interpreter, gone

An earlier version of this experiment had its own reader, checks, a
generator over plain `winnow` and an interpreter (`run.nika`) that walked a
grammar over an input. It is removed:

* **The crate has no interpreter**, so there is nothing of it to port. This
  port is the crate's macro, checked against it.
* **The interpreter could not run a grammar as the crate means it.** Actions,
  guards and computed bounds are Rust, so it could only build a tree of what
  the actions would have been given. `#[stream]`, `#[frame]`, `fold`,
  `par_fold`, `recover`, `state`, interning and byte input were read but not
  run.

The generated code runs all of it, as `transplant.sh` shows.

## Findings in Nikaia

The language carried the whole port, and the compiler met defects on the
way: each an internal error, a wrong refusal or a warning about code it did
not write, each fixed in Nikaia with a test. Most are listed below. The five
found first are in the history of this branch (a binding named `gen`,
`text(..)` over unlike alternatives, a user type named `ParseError`,
lifetimes of `ref` parameters, a grammar called on a `Text`).

* Keeping and lifetimes: #3730, #3731, #3738, #3780 (the keep plan put an
  owned `String` a variant moves into the function's keep).
* Copyable values behind references: #3734, #3735, #3736, #3737.
* Hash maps in public signatures and their seeds: #3733, #3750, #3751,
  #3752, #3777, #3778, #3779, #3781, #3782, #3783.
* Warnings about code the program did not write: #3801 (a `let` over a field
  of `self` refused as a move, NK1131, while NK1350 asked for exactly that),
  #3802 (a `match` subject lowered in parentheses, rustc's `unused_parens`),
  #3803 (an `Ok(())` after a body that has already left, rustc's
  `unreachable`).

The port builds without a warning.
