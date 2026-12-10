# winnow-grammar, written in Nikaia (experiment)

The front half of winnow-grammar - reading a grammar, checking it, and
running it - written in [Nikaia](https://github.com/Nikaia-Foundation/Nikaia)
instead of Rust. It is an experiment: what part of this crate can be said in
Nikaia today, how close it comes to the Rust original, and where Nikaia's
compiler stops.

| Rust crate | here |
| :--- | :--- |
| `winnow-grammar-model/src/parser.rs` (the DSL, read through `syn`) | `src/meta.nika`: the DSL as a Nikaia `grammar` |
| `winnow-grammar-model/src/model.rs` | `src/model.nika` |
| `validator.rs`, `analysis.rs` (compile errors of a grammar) | `src/check.nika` |
| `winnow-grammar-macros` (code generation to winnow) | `src/run.nika`: an interpreter instead |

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
nikaia run -- corpus ../tests/*.rs                 # every grammar! { } in Rust files
nikaia test                                        # tests/: output tests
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
way: an item ends at `name =`, `name @=`, `pub` and `rule`; a name followed by
`(` takes it as its arguments (`digit1 ("." digit1)?` is a call, there as
here); an argument for a parameter with a type other than `Rule<..>` is a
value (`resolve_value_arguments`).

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

## What it does not do

* **No code generation.** The crate's value is the winnow code it writes at
  compile time; here the grammar is interpreted. Writing Rust from the model
  is the obvious next step and fits Nikaia's model well (text out, no macros).
* Actions, guards and computed bounds are not evaluated (they are Rust).
* Not interpreted: `#[stream]`, `#[frame]`, `fold`/`par_fold`, `recover`,
  `extern rule`, `state`, interning, byte input. Their syntax is read; the
  interpreter refuses the built-ins and `extern rule` by name and ignores the
  attributes.
* The checks are those of the table above, not all of `validator.rs`.

## Findings in Nikaia (compiler `1c791153`)

The language carried the whole port; what stopped it were four compiler
defects, each an internal compiler error (`NK1343`) rather than a message:

1. **A binding named `gen` in a grammar** (`gen:Generics?`) is accepted by
   the parser with a note, then emitted once as `gen` and once as `r#gen`:
   rustc `cannot find value r#gen`. Probe: `entry rule top -> String =
   gen:word -> { gen.clone() }`.
2. **Alternatives of different types inside `text(..)`**:
   `t:text("\\" (x:any if(x != '\''))+ | any)` is lowered to a winnow choice
   whose arms yield different tuples, and rustc refuses the choice. The same
   alternatives as the arms of a rule with `-> { }` each work.
3. **A struct of ours named `ParseError`** in the same package as a grammar
   that is called from a `throws` function: the grammar's `ParseError` and
   ours meet in one `?`, rustc: `` `?` couldn't convert the error to
   `Thrown<ParseError>` ``. A name clash the checker should report.
4. **Lifetimes of `ref` parameters**: with `Machine { bs: ref Bytes, .. }`,
   `fn match_alts(g: ref Grammar, mut m: Machine, alts: ref Vec[Alt], ..)` is
   emitted as `alts: &'a Vec<Alt>` tied to `Machine<'a>`, so a local `Vec[Alt]`
   passed as `alts` "does not live long enough". Seen in this package; a small
   probe did not reproduce it yet. Worked around by an owned `src: String`.

The code here works around 1-4 (rename, separate rules, `RunError`, an owned
copy of the input); each place is small and named in this list.
