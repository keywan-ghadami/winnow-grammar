# winnow-grammar, written in Nikaia (experiment)

winnow-grammar - reading a grammar, checking it, running it and generating
the Rust parser for it - written in
[Nikaia](https://github.com/Nikaia-Foundation/Nikaia) instead of Rust. It is an experiment: what part of this crate can be said in
Nikaia today, how close it comes to the Rust original, and where Nikaia's
compiler stops.

| Rust crate | here |
| :--- | :--- |
| `winnow-grammar-model/src/parser.rs` (the DSL, read through `syn`) | `src/meta.nika`: the DSL as a Nikaia `grammar` |
| `winnow-grammar-model/src/model.rs` | `src/model.nika` |
| `validator.rs`, `analysis.rs` (compile errors of a grammar) | `src/check.nika` |
| `winnow-grammar-macros` (code generation to winnow) | `src/codegen.nika` and its runtime `src/codegen_rt.nika`; `src/run.nika`, an interpreter besides |

The grammar of grammars is itself a grammar: `Meta` in `src/meta.nika` reads
`grammar! { grammar Name { ... } }` text, and Nikaia compiles that grammar -
through winnow-grammar - into a parser. winnow-grammar reads itself.

## Running it

Build Nikaia's compiler (`cargo build --release -p nikaia` in a Nikaia
checkout), then in this directory:

```sh
nikaia run -- show  examples/calc.grammar          # the grammar as the model reads it
nikaia run -- check examples/recursion.grammar     # what winnow-grammar would refuse
nikaia run -- parse examples/calc.grammar expr "2 * (x + 1)"
nikaia run -- rust  examples/calc.grammar          # the Rust module for the grammar
nikaia run -- corpus ../tests/*.rs                 # every grammar! { } in Rust files
nikaia run -- transplant ../tests/values_test.rs   # the file with its grammar! blocks generated
nikaia test                                        # tests/: output tests
(cd rust-check && cargo run)                       # the generated calc and json parsers, compiled and run
```

```text
$ nikaia run -- parse examples/calc.grammar expr "1 + 2 + 3"
(expr (expr (expr (term (atom (i64 "1")))) (term (atom (i64 "2")))) (term (atom (i64 "3"))))
$ nikaia run -- parse examples/calc.grammar expr "2 * (x +"
error: expected operand; found end of input at line 1, column 9
```

## What it does

**Reading (`meta.nika`).** `use ...;` and the other `;` declarations, attributes,
`pub`, the optional `rule`, `extern rule`, generics, parameters, `-> Type`,
`# "label"` on a rule and on an alternative, `=` and `@=`, `|`, bindings,
string and character literals, calls with generics and positional or named
arguments, groups, `[ ]`, `{ }`, `?`, `*`, `+`, `{n,m}`, `p @ span`,
`peek`, `not`, `if(cond, "what")`, `=>` and actions. Rust inside a grammar
(types, actions, guards, value arguments) is cut out as balanced text and kept
as written. Where the Rust parser decides by tokens, this one decides the same
way: an item ends at `name =`, `name @=`, `pub` and `rule`; parentheses after a
name are its arguments only after generics, with a named argument, after a
built-in that takes one, or where they mention a value in scope - otherwise
they are a group, so `s:raw_ident ("." "x")?` binds the identifier
(`parse_rule_call`, `src/calls.nika`); `{..}` after a pattern is a bound only
where it starts with an integer or a value (`starts_repeat_bounds`); an
argument for a parameter with a type other than `Rule<..>` is a value, as
written (`resolve_value_arguments`).

**On this crate's own grammars** the `corpus` command reads every
`grammar! { }` in `tests/`, `benches/` and `examples/`: **220 of 220** are read,
and the checks report nothing on them.

**Checking (`check.nika`).** A rule defined twice; a call of a name that is no
rule, parameter or built-in; indirect left recursion; left recursion hidden
behind an element that may match nothing; a syntactic rule reached from `WS`;
an alternative identical to, or begun by, an earlier one whose action cannot
fail. Where the crate has a message, the message is the crate's: on
`tests/ui/ambiguity.rs`, `recursion.rs` and `ws_cycle.rs` the output is the
`.stderr` line of the trybuild test.

**Running (`run.nika`).** The model is walked while the input is read:
ordered choice, the cut, lexical and syntactic rules with the grammar's own
`WS` or plain whitespace, direct left recursion grown from its seed (as the
crate turns it into a loop), `# "label"` in messages, the furthest failure
with what was expected there, and the common built-ins (`ident`, the integer
and float types, `digit`/`digit1` and the other classes, `string`, `any`,
`eof`, `line_ending`, `list`, `paren`, `text`, `dec`, `count`, `until`).
Actions are Rust and are not run: a parse yields the tree the actions would
have been given, a node per rule call and per built-in token.

**Generating Rust (`codegen.nika`).** `rust FILE` writes one Rust module per
grammar, named after it: a function per rule over `&mut &str`, and for every
public rule without parameters `parse_RULE()` (a `winnow::Parser`) and
`parse_RULE_text(text) -> Result<T, String>`, the error rendered as
"expected one of ...; found ... at line L, column C". Its only dependency is
`winnow` 1.0; what the crate's runtime does is a small module `__rt` written
into each output (`codegen_rt.nika`): ordered choice, the cut as
`ErrMode::Cut`, the furthest failure with what was expected there, labels,
repetitions, `peek`/`not`/guards, the built-ins. Actions, guards, types and
value arguments are the Rust as written. What the crate does and this
generator does too:

* lexical and syntactic rules, the grammar's own `WS` or the default;
* direct left recursion turned into a loop from its seed;
* what a sequence yields (`()`, its one binding, or a tuple of them), and
  that an unbound group's alternatives may yield unlike values;
* a repetition of a character class (`digit{1,2}`, `any*`) yields the text
  it matched, any other one a `Vec`;
* rule parameters: `Rule<T>` and untyped ones take a parser, typed ones a
  value; named and positional arguments;
* `fold` (with `sep`, `min`, `max`, and in place when the step takes
  `&mut`), `par_fold` (in sequence, the merge unused, as without `rayon`),
  `recover`, `until`, `frame_end` (the boundary of the grammar's `#[frame]`),
  `list`, `paren`, `brace`, `[..]`, `{..}`, `text`, `dec`, `count`, `intern`,
  `p @ span`, `@=`, `# "label"`.

What it cannot write is a `compile_error!` in the module, with the reason, and
on stderr: `extern rule` (a parser written by hand), byte input (`byte`,
`bytes`), Rust parsers of the crate's input type (`super::f`).

**On this crate's own grammars:**

* `corpus`: **207 of 220** grammars are generated without a `compile_error!`;
  the 13 others are the three kinds just named.
* `transplant` writes each test, bench and example file of this crate with
  its `grammar!` blocks replaced by the generated modules. Compiled with
  `cargo build --keep-going`, **78 of the 98** files with a grammar have no
  error inside the generated code. The other 20 use what a generator over
  `&str` does not have: the crate's parse state (`_state` in actions, 45
  of the remaining errors), its diagnostics API, byte input, or a rule
  refused above. Outside the generated code, most of those files' tests
  call the crate's own API (`ParseContext`, `Diagnose`, ...) and do not
  build, as expected.
* `rust-check/` compiles the generated `calc` and `json` parsers and runs
  them: precedence, left associativity, a label in the error, a comment
  through `WS`, and a cut that stops the other alternatives.

## What it does not do

* The crate's `ParseContext` (state, `#[stream]`, diagnostics modes),
  interning (`ident` and `intern` yield a `String` here, not a `Symbol`) and
  byte input are not generated.
* The interpreter (`parse`) does not evaluate actions, guards and computed
  bounds (they are Rust); the generated code does.
* Not interpreted: `#[stream]`, `#[frame]`, `fold`/`par_fold`, `recover`,
  `extern rule`, `state`, interning, byte input. Their syntax is read; the
  interpreter refuses the built-ins and `extern rule` by name and ignores the
  attributes.
* The checks are those of the table above, not all of `validator.rs`.

## Findings in Nikaia

The language carried the whole port; what stopped it were five compiler
defects, each an internal compiler error (`NK1343`) rather than a message.
All five are fixed on Nikaia's branch `claude/optimistic-fermi-bya879`
(not yet on `develop`), each with a test in `tests/compiler/tests/`, and
the code here is written the plain way again; it builds only with a
compiler from that branch.

1. **A binding named `gen` in a grammar** (`gen:Generics?`) was emitted once
   as `gen` and once as `r#gen`. Fixed: the pattern and the action's prelude
   escape it alike (`grammar_binding_named_like_a_rust_keyword`).
2. **Alternatives of different types inside `text(..)`**
   (`CharLit`, `t:text("\\" (x:any if(x != '\''))+ | any)`) became a span over a
   choice whose arms yield different tuples. Fixed: only names the action can
   read make a `text(..)` a binding one
   (`grammar_text_over_unlike_alternatives`).
3. **A struct of ours named `ParseError`** beside a grammar called from a
   `throws` function met the grammar's `ParseError` in one `?`. The
   specification does not reserve the name, so both stay: the entries' error
   is then recorded as `grammar::ParseError` (`run.nika` throws its own
   `ParseError` again; `grammar_entry_beside_an_own_parse_error`).
4. **Lifetimes of `ref` parameters**: with `Machine { bs: ref Bytes, .. }`,
   storing a number or a `.clone()` of a part of `g: ref Grammar` (a field
   of a type declared in `model.nika`, or `name` bound from
   `Pat::Call(name, ..)`) into `m` tied `g` to the machine's input. Fixed in
   the views analysis (`views_a_number_stored_does_not_tie_its_source`,
   `views_a_part_of_a_type_declared_beside_does_not_tie_it`).
5. **A grammar called on a `Text`** (`Meta::file(block)` in `transplant`,
   `block` an element of a list of lines): `Text` did not satisfy the
   runtime's `Source`. Fixed (`grammar_entry_on_an_element_of_a_list`).

Found on the way and fixed there too: `rest.split_once(block)` counted
`block` as kept (`NK2105`), as the text methods' patterns were a list of
names that missed `split_once`; and `text.bytes()` (a sequence) was accepted
for a `ref Bytes` parameter and became Rust that did not compile.
