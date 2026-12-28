# Grammar Syntax Reference

This document serves as the reference for the **Grammar Definition Language** shared by all backends (`syn-grammar`, `winnow-grammar`).

## Defining Grammars

Grammars are defined using the `grammar!` macro. A grammar block contains a set of rules.

```rust
# use winnow_grammar::grammar;
# fn main() {
grammar! {
    grammar MyGrammar {
        start = "hello"
    }
}
# }
```

## Rules

A rule consists of a name, a return type, a pattern, and an action block.

```text
rule name -> ReturnType = pattern -> { action_code }
```

- **`name`**: The name of the rule.
- **`ReturnType`**: The Rust type returned by the rule.
- **`pattern`**: The grammar pattern to match.
- **`action_code`**: A Rust block that constructs the return value.

A visibility before the rule name (`pub`, `pub(crate)`, `pub(super)`,
`pub(in path)`) is given to every function generated for the rule:
`parse_name`, and under `#[stream]` also `parse_name_reader` and
`parse_name_reader_each`. The functions live in the module the grammar
generates (`pub mod Name { … }`), so the visibility is read from there:
`pub(super)` reaches the module that holds `grammar!`, `pub(crate)` the
whole crate. A rule without one is private to the grammar.

### Lexical vs. Syntactic Rules (Case Sensitivity)

The casing of a rule's name determines its whitespace handling:

- **Syntactic Rules (lowercase)**: Rule names starting with a **lowercase** letter (e.g., `rule expression`) allow implicit whitespace between patterns.
- **Lexical Rules (UPPERCASE)**: Rule names starting with an **uppercase** letter (e.g., `rule IDENTIFIER`) are **lexical**. They do **not** allow implicit whitespace between patterns.

```rust
# use winnow_grammar::grammar;
# fn main() {
#     grammar! {
#         grammar Test {
// Syntactic: matches "a + b"
 add = "a" "+" "b"

// Lexical: matches "ab", but NOT "a b"
 AB = "a" "b" 
#         }
#     }
# }
```

## Syntax Guide

### Sequences & Bindings
Match a sequence of patterns. Use `name:pattern` to bind the result to a variable available in the action block.

```rust
# use winnow_grammar::grammar;
# fn main() {
#     grammar! {
#         grammar Test {
 assignment -> (&'a str, i32) =
    name:raw_ident "=" val:i32 -> { (name, val) }
#         }
#     }
# }
```

### Spans: where something was

`pattern @ name` binds the byte range the pattern matched, beside the value:

```rust,ignore
pub assignment -> Node = n:raw_ident @ at "=" v:expr -> { Node::new(n, at, v) }
```

`at` is a `Range<usize>` of byte offsets into the input. A whole rule's span is
`@=` before the action, which binds `_span`:

```rust,ignore
pub node -> Node @= a:raw_ident -> { Node::new(a, _span) }
```

The range excludes whitespace the rule's wrapper consumed before it: a span
starts where the pattern does.

**Byte offsets, and where a person looks.** Offsets are what the input knows,
they cost nothing to produce, and they slice the source. Line and column need
the source and a scan, so they are a step you take on the spans you actually
report:

```rust,ignore
use winnow_grammar::span::{line_column, SpanExt};

assert_eq!(at.text(source), "counter");
let ((line, col), _end) = at.line_columns(source);
eprintln!("{line}:{col}: too many of these\n{}", at.caret(source));
```

It is the same function the error messages use, so a span and a diagnostic
cannot disagree about where something is - `at.caret(source)` is the line with
a caret under the span, the two lines `ParseError::render` prints under its own
message.

### Alternatives
Match one of several alternatives using `|`. The first one that matches wins.

```rust
# use winnow_grammar::grammar;
# fn main() {
#     grammar! {
#         grammar Test {
 choice -> bool = 
    "yes" -> { true }
  | "no"  -> { false }
#         }
#     }
# }
```

Where the choice's value is read - bound, or as the value of its group - its
alternatives must yield the same type. Where nobody reads it, they need not:
an unbound group in a sequence or under `?`, `*`, `peek(…)`, `not(…)`,
`count(…)`, the terminator of `until(…)` or the synchronization point of
`recover(…)` throws each alternative's value away, so a literal may stand
beside a literal and a lookahead: `"b" not(("," | ":" not("x")))`.

### Repetitions
- `pattern*`: Match zero or more times. Returns a `Vec` (or the grammar's
  `collect L;` list - see *Collections* below).
- `pattern+`: Match one or more times. Returns a `Vec`.
- `pattern?`: Match zero or one time. Returns an `Option`.
- `pattern{n}`: Match exactly `n` times. Returns a `Vec`.
- `pattern{n,}`: Match at least `n` times. Returns a `Vec`.
- `pattern{n,m}`: Match between `n` and `m` times. Returns a `Vec`.

```rust
# use winnow_grammar::grammar;
# fn main() {
#     grammar! {
#         grammar Test {
 list -> Vec<i32> = elements:i32* -> { elements }
#         }
#     }
# }
```

**Bounded repetition.** `*` and `+` say *unbounded*. Where the format fixes a
width, say so — the parser then knows it, and a fixed-width format is parsed as
one rather than scanned:

```rust
# use winnow_grammar::grammar;
# fn main() {
#     grammar! {
#         grammar Test {
// A temperature like `-12.3` or `4.5`: one or two whole digits, exactly one
// decimal. Parsed as tenths, so the arithmetic stays integral.
 TENTHS -> i32 =
    neg:"-"? whole:digit{1,2} "." frac:digit
    -> {
        let mut v: i32 = 0;
        for b in whole.bytes() { v = v * 10 + (b - b'0') as i32; }
        v = v * 10 + (frac as i32 - '0' as i32);
        if neg.is_some() { -v } else { v }
    }
#         }
#     }
# }
```

**What a repetition yields.** Its elements, as a `Vec` (or the list `collect
L;` names) — *unless* the element
is a character class, in which case it yields the text it matched (`&'a str`).
`{n,m}` is borrowed from regular expressions, where `\d{1,2}` matches text and
not a list of characters, and a `Vec<char>` there would copy input the parser
has already walked over. So `whole` above is a `&str`, and `digit*` is the
`digit0` the built-in table never had, `digit+` the `digit1` it has.

The character classes are `digit`, `hex_digit` and `any`: they consume exactly one
character and yield that character unchanged. `char` is **not** one, although
it yields a `char` — it parses a character *literal*, so `'\n'` is four
characters of input and one of value, and its text is not its value; `char{2}`
still yields a `Vec<char>`. A repetition of a rule likewise yields its
elements, because those are values the parser built.

In a syntactic (lowercase) rule the text includes the whitespace between the
elements, since that is what the parser consumed — one more reason a numeric
run belongs in a lexical rule, as it already did.

Bounds are **greedy and possessive**, like `*` and `+`: the repetition takes as
many elements as it can up to the upper bound and never gives one back to help a
later pattern match. At the upper bound it stops, and what follows sees the rest
of the input — `digit{2}` against `123` matches `12` and leaves `3`. Below the
lower bound the element's own error is the failure.

An element that can match the empty input still owes the lower bound: `("a"?){3}`
matches the empty input three times, as `(a?){3}` does in a regex. Beyond the
lower bound an empty match ends the repetition rather than repeating forever.

An upper bound below the lower one, and a bound that can match nothing (`{0}`,
`{0,0}`), are rejected where they are written.

> **Braces:** `{ pattern }` is still the braced-delimiter pattern. Only a brace
> group whose content **starts with an integer** is read as a bound, so
> `x { y }` is unchanged. For the one group that is now ambiguous — braces
> around an integer literal — write the keyword form, `x brace(2)`, exactly as
> `( … )` takes `paren( … )` because the bare form is a group. A delimiter
> keeps its keyword form for as long as its bare form means something else;
> `[ … ]` is ambiguous with nothing and has none.

### Delimiters
To match literal delimiters (parentheses, brackets, braces) in the input, use the specific delimiter syntax. This avoids ambiguity with grouping parentheses.

`[ … ]` and `{ … }` are written bare; `( … )` is a group, so its delimiter form
is `paren( … )`. `{ … }` also has the keyword form `brace( … )`, needed only
when the content starts with an integer literal — the bare form would read as a
repetition bound.

- `paren(pattern)`: Matches `( pattern )`.
- `[ pattern ]`: Matches `[ pattern ]`.
- `{ pattern }`: Matches `{ pattern }`.

```rust
# use winnow_grammar::grammar;
# fn main() {
#     grammar! {
#         grammar Test {
 tuple -> (i32, i32) = 
    paren(a:i32 "," b:i32) -> { (a, b) }
#         }

#     }
# }
```

Use standard parentheses `(...)` **only** for logical grouping of patterns (e.g., inside an alternative).

```rust
# use winnow_grammar::grammar;
# fn main() {
#     grammar! {
#         grammar Test {
 group = ("a" | "b") "c"
#         }
#     }
# }
```

### Literals
Match specific tokens or text using string literals.

```rust
# use winnow_grammar::grammar;
# fn main() {
#     grammar! {
#         grammar Test {
 kw  = "fn" "name"
#         }
#     }
# }
```

For matching Rust literals as values, use the `lit_*` built-ins:
- `lit_str`: Matches a string literal.
- `lit_int`: Matches an integer literal.
- `lit_char`: Matches a character literal.
- `lit_bool`: Matches `true` or `false`.
- `lit_float`: Matches a floating-point literal.

### Built-in Primitives
The following primitives are "portable" and expected to be available in all backends, though their exact return types may vary slightly (e.g., `String` vs `syn::Ident`).

| Parser | Description |
|---|---|
| `ident` | An identifier (e.g., variable name), interned - a `Symbol`. |
| `raw_ident` | The same characters, borrowed from the input, not interned. |
| `intern(p)` | Runs `p` and interns its text: `Symbol`. See below. |
| `string` | A string literal (same as `lit_str`). |
| `u32` | Unsigned 32-bit integer. |
| `i32` | Signed 32-bit integer. |
| `bool` | Boolean (`true` or `false`). |
| `alpha` | Alphabetic characters. |
| `digit` | A single digit (`char`). |
| `digit1` | One or more digits (`&str`). |
| `hex_digit` | A single hex digit, `0`-`9`, `a`-`f`, `A`-`F` (`char`). |
| `hex_digit0`, `hex_digit1` | Zero/one or more hex digits (`&str`). |
| `whitespace` | Explicit whitespace matching. |
| `eof` | End of input. |

*Note: Backends may provide additional specialized built-ins.*

**The integers** (`u8` … `u128`, `usize`, `i8` … `i128`, `isize`) read `0`,
or a digit `1`-`9` and the digits after it; a signed one takes a `+` or `-`
before a digit that is not `0`, so `-0` and `+05` are no number. `007` is `0`
with `07` left over. A value its type cannot hold is a parse error at the
start of the number that says so ("number too large to fit in target type").

**How a character class is matched.** `digit1`, `alpha1`, `hex_digit*`,
`oct_digit*`, `binary_digit*`, `space*`, `multispace*` and the implicit
whitespace skip do not test one character at a time. They test eight bytes at a
time in a single register (`winnow_grammar::ascii::AsciiClass`), which is
between as fast as before and ~8x faster depending on how long the run is.

Nothing about what they *mean* changes, and the scan cannot stop inside a
character: a `&str` is valid UTF-8, every byte of a multi-byte character is
`>= 0x80`, and no ASCII class contains such a byte - so the slice it cuts is
always a valid `&str`. `raw_ident` is the one class that is not pure ASCII
(`über` is one identifier): it scans its ASCII stretch by word and decodes a
single `char` only where a byte `>= 0x80` says it must. That is deferred
decoding - see `docs/adr/adr23-deferred-decoding.md`.

### Capturing text: `text(p)` and `dec<T>(p)`

A repetition of a *rule* yields its elements, as a `Vec` - right when the
elements are what you want, and a heap allocation when they are not.
**`text(p)`** hands back the input `p` consumed instead - `&'a str`, borrowed
from the input, no allocation, whatever `p` is:

```rust,ignore
NAME  -> &'a str = s:text(alpha1 digit*)  -> { s }
CODE  -> Symbol  = s:intern(text(digit{3})) -> { s }
```

Several patterns inside it are a **sequence**, not several arguments, and go
through the ordinary sequence machinery - so the whitespace between them is
whatever it would be outside the `text`.

Over a run of a character class it is a no-op and costs nothing:
`text(digit{1,2})` *is* `digit{1,2}`, which already yields the text it matched.
Write it where it reads better, not for an effect.

**`dec<T>(p)`** goes one step further and reads that text as a number:

```rust,ignore
TENTHS -> i32 =
    neg:"-"? whole:dec<i32>(digit{1,2}) "." frac:dec<i32>(digit)
    -> { let v = whole * 10 + frac; if neg.is_some() { -v } else { v } }
```

It is not a faster way to parse a number - it costs what `text(p)` plus the
same fold written in the action costs. It is there so that fold is not written
out at every numeric field, and because **a value the named type cannot hold
is a parse error** ("number too large to fit in target type") rather than a
`v * 10 + d` that wraps in release and panics in debug. The type is the one
the call names; without one it is inferred from the action.

Where this matters most: a bounded run of digits that becomes a number used to
copy its characters onto the heap first. Not doing that is worth about 40% of
a small numeric rule - see `benches/repetition.rs`, whose header carries
what the measurements established.

### Interning: `ident` and `intern(p)`

`ident` returns a `Symbol` - a 4-byte id for the text, taken from the
interner the `ParseContext` carries. Two occurrences of the same identifier
in one parse are the same `Symbol`, so a consumer compares ids instead of
strings; `ctx.interner.resolve(sym)` gives the text back.

`intern(p)` is the general form, and `ident` is exactly `intern(raw_ident)`.
The argument is an ordinary pattern whose output is text, so anything that
yields `&str` can be interned - a field value, a quoted string, a rule of
your own:

```rust,ignore
pub CITY -> Symbol = s:intern(until(";")) -> { s }
pub key  -> Symbol = s:intern(string)     -> { s }
```

Anything yielding text can be interned, which is what `text(p)` is for: a
bounded run (`intern(text(digit{3}))`) has no text of its own to give until
`text` borrows it.

`intern` is a `Symbol` factory, nothing more: it does not trim, lower-case or
otherwise normalise. An action block reaches the context directly as
`_state` when you need that - `-> { _state.intern(&s.to_lowercase()) }`.
`_state.intern(…)` is what `ident` and `intern(…)` call: it goes through the
context's lookup cache, where `_state.interner.intern_string(…)` goes straight
to the interner and is ~2.5x slower on a word the parse has seen before. Both
return the same symbol.
Every action gets `_state`, whether or not it names one; the `_` prefix keeps
an unused one quiet, and an action may bind the name itself, which shadows it.

**Reaching the user state: declare it.** A rule is generic over the state
type, so `_state.user_state` has the type of a type parameter in an action and nothing can be done
with it. A grammar that wants its own state says so - see
[Declaring a state](#declaring-a-state-state-t) below - and then writes
`_state.user()`.

**The symbol is a number you can use.** `Symbol::index()` is its position in
the interner: dense, zero-based, in the order the interner first saw each
string. The `n` distinct strings it holds have the indices `0..n`
(`InternerContext::len()`), so a caller's own table is a plain `Vec` addressed
in one step - no second lookup at aggregation time:

```rust,ignore
let i = sym.index() as usize;
if i >= totals.len() { totals.resize(i + 1, 0); }
totals[i] += temp;
```

The index means nothing outside the interner that produced it: it depends on
the order strings were first seen, so it differs between runs over different
input, between two interners over the same input, and - when the pieces of a
`par_fold` share one interner - on how the threads interleaved. Do not persist
it and do not read order into it. `resolve` is the way back to the text.

**Which hasher the interner uses** is a cargo feature, not a type parameter:
by default `ahash`, seeded per process; `ahash-compile-time-rng` for
WebAssembly, seeded per build; with neither, std's `RandomState`. README's
*Cargo features* has the numbers and the WebAssembly choice.

**An interner of a different kind is `interner I;`.** Declared like `state`, it
sends `ident` and `intern(…)` to an interner of your own instead of the one in
the context:

```rust,ignore
struct Slots { names: Vec<String> }

impl winnow_grammar::Interner for Slots {
    fn intern(&mut self, text: &str) -> Symbol { todo!() }   // the slot number is the id
    fn resolve(&self, symbol: Symbol) -> &str { &self.names[symbol.index() as usize] }
}

grammar! {
    grammar Measurements {
        interner Slots;
        pub row -> Symbol = c:ident ";" digit1 -> { c }
    }
}
```

`Symbol` stays the identity type, so no rule's return type changes -
`Symbol::from_index` is how an implementation makes one, and the contract is
that the number must be one *it* assigned. The declaration is a bound like
`state`'s, so one state can carry both and two grammars with different
interners can run over one context. A declared interner does **not** go through
the context's lookup cache: that cache belongs to the built-in interner, and an
interner whose lookup is already a slot index has nothing to gain from one.

What this decides beyond speed: whether the interner can be *shared* across the
pieces of a `par_fold`, whether it must be thread-safe, and whether a merge has
to remap identities are all consequences of which interner you name -
`docs/adr/adr22-the-interner-is-the-choice.md` has the table.

Two properties come from the interner rather than from `intern`.

Two properties come from the interner rather than from `intern`. An
alternative that interns and then backtracks leaves its entry behind - no
symbol is ever wrong, the interner just holds more than the result names. And
a symbol is meaningful only against the interner that made it, which is what
the `par_fold` note below is about.

## Declaring a State: `state T;`

A grammar that has to keep something of its own while parsing - a symbol table
with scopes, an arena, a slot table whose numbers index an accumulator - names
the type once:

```rust,ignore
#[derive(Clone, Debug, Default)]
struct Seen { words: usize }

grammar! {
    grammar Counting {
        state Seen;

        pub word -> usize = w:alpha1 -> {
            _state.user().words += 1;      // `&mut Seen`
            w.len()
        }
    }
}
```

`_state.user()` is the accessor; it is a method rather than a second binding,
so it holds no borrow across the rest of the action and the context's own
fields (`_state.interner`, …) stay usable in the same action, in any order.

The declaration is a **bound, not a substitution**: a rule still takes any
state, and requires only that it provides a `Seen`. A state that *is* a `Seen`
satisfies that with nothing to write, and one state can satisfy several
grammars at once by implementing `StateOf` for each:

```rust,ignore
struct App { seen: Seen, names: Names }
impl StateOf<Seen>  for App { fn state(&mut self) -> &mut Seen  { &mut self.seen } }
impl StateOf<Names> for App { fn state(&mut self) -> &mut Names { &mut self.names } }
```

A parse then runs with `ParseContext::with_state(App::default())` and both
grammars find their part. A state that provides nothing of the sort is
rejected where it is passed, in the grammar's own words:

```text
error: the grammar declares `state Table`, but this parse's state does not
       provide one
   = note: parse with a state of type `Table`, or implement `StateOf<Table>`
           for the state you have
```

A grammar declares at most one `state`; a grammar that needs two things names
the type that holds both. A grammar that declares none is generic over the
state exactly as before - the declaration adds a bound and changes nothing
else, `parse_<rule>_pieces` and its `new_context` closure included.

**Testing.** `parse_test` is fixed to `ParseContext<()>` so that the common
test needs no turbofish; a grammar with a state uses `parse_test_in(state,
input)` beside it (`winnow_grammar::testing::WinnowTestExtWith`).

**What backtracking does to it.** Nothing, in the sense that matters: a branch
that writes to the state and then loses has still written. There is no
snapshot at alternative granularity, so state that a grammar writes wants to
be *idempotent* - assigning a slot twice yields the same slot, exactly as
interning does. A count or a sum belongs in what a rule returns and what
`fold` combines, where a lost branch's value is discarded with it. A write to
the state after a cut (`=>`) is no exception. Once the rule that holds the cut
has succeeded, an enclosing alternative that fails later is retried as usual,
and so whatever the rule wrote to the state stays there. A failed *parse* is a
different matter and is handled: under the default `Diagnose::Replay` the
state is restored before the diagnosing pass, so an action runs once.

## Byte input: `input bytes;`

A grammar reads text unless it says otherwise. One that declares `input
bytes;` reads `&[u8]` - a binary format, or a text format that arrives as
bytes nobody has checked - and checks as UTF-8 only what it turns into text,
where it turns it into text (ADR 25):

```rust,ignore
grammar! {
    grammar Stations {
        input bytes;

        #[frame(boundary = "\n")]
        pub ROW -> (&'a str, i32) =
            name:text(until(";" | frame_end)) ";" t:dec<i32>(digit{1,2}) "\n" -> { (name, t) }
    }
}
```

The declaration sits beside `state T;` and `interner I;`, at most once per
grammar. Every rule then takes `ParseBytes<'a, S>`
(`Stateful<LocatingSlice<&'a [u8]>, ParseContext<S>>`) in place of
`ParseInput<'a, S>`, and `frames_<rule>` and `parse_<rule>_pieces` take
`&'a [u8]`. The context, the state, the interner, the diagnose modes and the
frames are the same as in a text grammar, and so is everything else on this
page; what differs is what some patterns yield:

| Pattern | Text grammar | Byte grammar |
| :--- | :--- | :--- |
| a literal, `line_ending`, `frame_end` | `&'a str` | `&'a [u8]` |
| `until(t)` | `&'a str` | `&'a [u8]`, unchecked |
| `bytes(p)` | rejected | `&'a [u8]`: what `p` consumed, unchecked |
| `byte`, `byte*` | rejected | `u8`, one raw byte; a run is `&'a [u8]`, unchecked |
| `text(p)` | `&'a str` | `&'a str`, **checked** as UTF-8 |
| `intern(p)`, `ident` | `Symbol` | `Symbol`, checked on an interner miss |
| `alpha1`, `digit1`, `space0`, …, `digit{n,m}` | `&'a str` | `&'a str`: ASCII, text by construction |
| `raw_ident`, `string`, `char` | decoded | decoded **with validation** |
| `any`, `any*` | `char`; a run is `&'a str` | `char` decoded **with validation**; a run is `&'a str`, checked |
| `dec<T>(p)`, `u8` … `f64`, `bool`, `eof` | the value | the value |

**What is compared is not checked.** A literal, an ASCII class, the whitespace
skip, a frame boundary and `eof` compare bytes, and nothing they accept can be
invalid UTF-8; they cost what they cost in a text grammar. An ASCII class
still yields `&'a str`. A run of digits and the text under `dec<T>(p)` are
turned into text with one `is_ascii` over their few bytes. **What becomes
text is checked where it becomes text**: `text(until(";"))` is how a name read
from bytes becomes a `&str`. A grammar that wants the bytes writes `bytes(…)`
instead.

**Interning checks only what it has not seen.** `intern(p)` asks the interner
first; a name it already holds came from a `&str` and is not checked again. On
the context's interner that is a hit in its lookup cache. A declared interner
answers through `Interner::lookup_bytes`, whose default checks and interns -
correct for every interner; one that can look bytes up itself overrides it and
answers `None` for what it does not hold.

**A bad byte is a hard error at its own offset.** It is a cut, not a
backtrack - no alternative that reads the same bytes as text can succeed - and
the message names the byte:

```text
invalid UTF-8 at byte 6: 0xff at line 2, column 3
   2 | ab�c;
         ^
```

`ParseError::render` and `line_column` take the input as text or as bytes;
over bytes that are not UTF-8 they count lines in `\n` bytes and show the line
lossily, the bad byte as `U+FFFD`. Under `par_fold` the offset is the byte's in
the whole input, whichever piece found it.

## Collections: `collect L;`

A bound repetition (`xs:x*`, `xs:x+`, `xs:x{n,m}`, `xs:recover(r, s)*`)
collects its elements into a `Vec` unless the grammar says otherwise. One that
declares `collect L;` collects into `L<T>` instead, for elements of type `T`,
in every repetition it writes:

```rust
# use winnow_grammar::{grammar, Collect};
# use winnow_grammar::testing::WinnowTestExt;
#[derive(Debug, PartialEq)]
pub struct List<T>(Vec<T>);

impl<T> Collect<T> for List<T> {
    fn empty() -> Self { List(Vec::new()) }
    fn push(&mut self, item: T) { self.0.push(item) }
    fn len(&self) -> usize { self.0.len() }
}

grammar! {
    grammar Numbers {
        collect List;

        pub rule numbers -> List<i32> = ns:i32* -> { ns }
    }
}
# fn main() {
Numbers::parse_numbers()
    .parse_test("1 2 3")
    .assert_success_is(List(vec![1, 2, 3]));
# }
```

`L` is a path - `collect crate::block::List;` - naming a type with one type
parameter, the element type; `L<T>` implements `winnow_grammar::Collect<T>`:
`empty()` to start from, `push` to append, `len` to count. The repetition calls
nothing else: `len` is what it tests the bounds against and how it numbers the
element that failed (`in item 3`). `Collect` is implemented for `Vec<T>` and
`VecDeque<T>`. The declaration sits beside `state T;`, `interner I;` and
`input bytes;`, at most once per grammar.

What does not collect is not affected: a run of a character class is still the
text it matched, a repetition nobody names is still discarded, and `count(…)`,
`fold(…)` and `x?` yield what they did. An action that builds a list itself
(`-> { vec![v] }`) builds what it writes.

**What it costs.** Nothing over a `Vec`. A grammar that declares nothing calls
the loop it always did, `rt::repeat_recording_bounded`, which is
`rt::repeat_collecting_bounded` at `C = Vec<T>`; a declared list is the same
loop at `C = L<T>`. `Collect`'s methods are static calls, so a list whose
`push` and `len` inline costs what a `Vec` does; for `Vec` itself callgrind
counts the same instructions as before the trait existed.

**Generated code names the standard library by full path** -
`::std::vec::Vec`, `::core::option::Option`, `::core::result::Result::Ok` -
so a crate with a `Vec`, `String`, `Option`, `Result` or `Box` of its own in
scope (`use super::*` brings it into the grammar's module) expands as any other.
What the grammar writes itself - a rule's return type, an action - means what
it means where the grammar is written.

## Hand-written Parsers: `extern rule`

A parser that is easier to write in Rust than in the DSL - a scanner of your
own, a token the grammar cannot express, a lookup in the interner - is
declared in the grammar and written next to it. It is called from generic
code, so it is generic over the state type too - which is exactly how it
reaches a declared state: bound it with `StateOf<T>` and call `.state()`.

```rust,ignore
fn city<'a, S>(i: &mut ParseInput<'a, S>) -> Result<usize, ParseError>
where
    S: Clone + std::fmt::Debug + StateOf<Slots>,
{
    let name: &str = take_till(1.., ';').parse_next(i)?;
    Ok(i.state.user_state.state().slot(name))
}
```

```rust,ignore
use winnow::token::take_till;
use winnow::Parser;
use winnow_grammar::{error::ParseError, grammar, ParseInput, Symbol};

// The signature: winnow's own, over `ParseInput`, returning this crate's
// `ParseError` - not `ErrMode<ParseError>`, and not the grammar's error type
// parameter. The generated code converts it (`Diagnostics::from_parse_error`)
// and drops it in the fast pass, so a hand-written parser costs nothing there.
fn city<'a, S: Clone + std::fmt::Debug>(i: &mut ParseInput<'a, S>) -> Result<Symbol, ParseError> {
    let s: &str = take_till(1.., ';').parse_next(i)?;
    Ok(i.state.intern(s))   // the context is reachable here, cache and all
}

grammar! {
    grammar Cities {
        // Declares that `city` exists and what it returns. Without this the
        // validator rejects the call as an undefined rule.
        extern rule city -> Symbol;

        pub row -> (Symbol, i32) = c:city ";" t:i32 -> { (c, t) }
    }
}
```

The declaration is `extern rule name -> Type;`, optionally with parameters
(`extern rule pair(a, b) -> (A, B);`) and generics. It only tells the validator
the name exists; the call site emits a plain path, so the function has to be in
scope where the `grammar!` macro is.

A hand-written parser runs in both passes of ADR 17 (the fast one and the
diagnosing replay), so the same rules apply to it as to an action: it may
intern freely - that is idempotent - and anything else it mutates has to
tolerate running twice.

Under a `#[frame]` the check cannot see into it, so whether it is safe to cut
around is yours to know - see *Where the check stops* under Frames.

In a grammar with a `#[stream]` rule, a hand-written parser that decides by
looking far ahead - a search for a closing delimiter - calls `rt::touch` when
it reached the end of its input, and a position it takes by hand is moved with
`rt::span_at`: see *Hand-written parsers in a stream grammar*.

## Backends

The DSL is shared with other backends in principle - the model crate
(`winnow-grammar-model`) parses and validates a grammar without knowing which
one generates code. In practice **`winnow-grammar` is the only backend, and
the DSL currently assumes it.** The clearest place this shows is the built-ins
that take a positional argument: which names those are is a fixed list in the
grammar parser (`separated`, `repeated`, `intern`), because parsing runs
before the backend is known. A second backend with a different set would need
that list to come from the backend - an arity on `BuiltIn` and a parse that
carries it (`feature-requests.md` §1). Until such a backend exists, the list
stays where it is.

## Operators

### Cut Operator (`=>`)
The cut operator commits to the current alternative. If the pattern *before* the `=>` matches, the parser will **not** backtrack to other alternatives if the pattern *after* the `=>` fails.

**How far it reaches: all the way up, or to the `recover(…)` around it.** A
cut that fires is not local to its rule - it is winnow's `cut_err`, and the
failure propagates out of the rule that wrote the cut, so an alternative *in a calling rule* is not tried either:

```rust,ignore
rule keyed -> u32 = "k" => v:u32 -> { v }

pub caller -> u32 =
    v:keyed "!" -> { v }
  | "k" "?"     -> { 999 }     // never reached for input `k?`
```

For `k?` the first alternative calls `keyed`, whose cut fires after `k`, and
the parse fails rather than trying the second. That is the point of a cut -
"this input is wrong, do not go looking elsewhere" - and it is what makes the
position and message of the error the committed one's. It also means a rule
that cuts is not a drop-in inside someone else's alternatives: put the cut
where the commitment belongs, which is usually after the token that identifies
the construct. `tests/cut_test.rs` pins the reach in both directions.

**Which error a failed cut reports: its own.** Errors are ranked by progress -
the attempt that got farthest wins, also one that an `x?`, `x*` or an
alternative gave up along the way. A cut changes that for what was recorded
*before* it: once `p` in `p => q` matched, a failure in `q` is the error,
even where an attempt made while `p` was parsed got farther. Only what was
recorded *after* the cut competes with it.

```rust,ignore
pub tag -> &'a str = "!" s:name => if(s == "ok", "a declared handle") -> { s }
rule name -> &'a str = s:raw_ident ("." "x")? -> { s }
```

On `!foo.y` the guard fails at offset 4, `name`'s `("." "x")?` got to offset
5 - the message is `a declared handle`, not ``expected `x` ``.

The cut holds as long as the sequence that wrote it: when that sequence
matched, what its cut set aside competes again. `t:tag ")"` on `!ok.y)` fails
at the `)` - a plain backtracking failure, no cut decided it - and reports
``expected `x` `` one byte further on, as without the cut.

**The whitespace after a cut is under it too.** In a syntactic rule the
trivia skipped between the elements after `=>` belongs to what the cut
committed to: a `WS` that can fail, failing there, is a cut failure like any
element's, and no alternative is tried after it. The skip *in front of* the
`=>` comes before the commitment and still backtracks. (Before, every skip
backtracked - with `WS -> () = " "* not("~")`, `"k" => "a" "b" | "k" "a~b"`
took the second alternative on `ka~b`; now it fails. A `WS` that cannot fail,
`(" " | COMMENT)*` and the like, behaves as before.) `tests/cut_trivia_test.rs`
pins it; `tests/cut_error_wins_test.rs` pins which error is reported, in
memory and through `#[stream]`.

```rust
# use winnow_grammar::grammar;
# #[derive(Debug)]
# pub enum Stmt<'a> {
#     Let(&'a str, Box<Expr>),
#     Expr(Box<Expr>),
# }
# #[derive(Debug)]
# pub struct Expr;
# fn main() {
#     grammar! {
#         grammar Test {
 stmt -> Stmt<'a> =
    "let" => name:raw_ident "=" e:expr -> { Stmt::Let(name, Box::new(e)) }
  | e:expr -> { Stmt::Expr(Box::new(e)) }

expr -> Expr = i32 -> { Expr }
#         }
#     }
# }
```

### Lookahead (`peek`, `not`)
- `peek(pattern)`: Succeeds if `pattern` matches, but does not consume input.
- `not(pattern)`: Succeeds if `pattern` does *not* match.

```rust
# use winnow_grammar::grammar;
# fn main() {
#     grammar! {
#         grammar Test {
check = "a" peek("b")
#         }
#     }
# }
```

`name:peek(pattern)` binds what `pattern` matched - the value `name:pattern`
would bind - and still consumes nothing. A peeked value can decide what comes
next:

```rust
# use winnow_grammar::grammar;
# fn main() {
#     grammar! {
#         grammar Test {
item -> usize = n:peek(usize) if(n < 10) c:usize "x" -> { c }
              | n:usize -> { n }
#         }
#     }
# }
```

The binding goes outside the lookahead, as with `name:recover(…)` and
`name:until(…)`; `peek(name:pattern)` is an error. `not(…)` cannot be bound,
outside or in: it succeeds only where nothing matched, so there is no value.
Whatever runs inside a lookahead runs - actions, and writes to the state,
which are not undone (ADR 26) - whether its value is bound or not.

### Lexical Control (`lex`, `spaced`)
- `lex(pattern)`: Forces a **lexical context** (no implicit whitespace) for the duration of the pattern.
- `spaced(pattern)`: Forces a **syntactic context** (implicit whitespace allowed) even inside a lexical rule.

```rust
# use winnow_grammar::grammar;
# fn main() {
#     grammar! {
#         grammar Test {
 word -> &'a str = lex(w:raw_ident) -> { w }
 CAST_OPERATOR = "as" spaced("<" T ">")
rule T = "bool"
#         }
#     }
# }
```

### Special (`until`, `count`, `eof`, `fail`, `recover`)

- **`until(terminator)`**: Consumes input until `terminator` is matched, and **returns the text it skipped** (`&'a str`). The terminator is not consumed. With no terminator in the rest of the input it consumes to the end rather than failing.
- **`until(terminator; max: n)`**: as `until(terminator)`, but more than `n`
  bytes before the terminator is **no match**, and the next alternative is
  tried (ADR 31). `n` is a Rust expression, a `const` or a literal.
- **`until(terminator; keep: n)`**: always matches and yields the field's
  first `n` bytes (in text, never a split character); the rest up to the
  terminator is consumed. In a stream the rest of a field longer than the
  stream holds is dropped as it arrives, so a line of any length costs its
  head. There no failure after a `keep:` may backtrack into the dropped
  bytes: the `until` stands behind a cut `=>` in its sequence or right
  before one, outside any `?`, `*`, `+` or alternative it could fail back
  to, and not in `peek`, `not` or `recover`; a rule that ends in one is
  called the same way where a failure after the call could go back to an
  alternative. A failure nothing catches only ends the parse. Without it
  the grammar does not compile. `keep: 0` is refused (ADR 31).
- **`count(pattern)`**: Returns the number of times `pattern` matched (as `usize`).
- **`eof`**: Succeeds only at the end of the input.
- **`fail("message")`**: Explicitly fails with a custom error message.
- **`recover(rule, sync)`**: If `rule` fails, skips input until `sync` is
  found, consumes it, and yields `None` instead of failing. What went wrong is
  not lost: `ParseContext::recoveries` counts them, and `recovered` holds the
  errors themselves whenever the diagnosing engine is the one running. A parse
  that recovers *succeeds*, so under the default `Diagnose::Replay` only the
  fast pass runs and there is nothing to keep - the count is what tells you to
  look, and `Diagnose::Eager` is what makes it say why:

  ```rust,ignore
  let mut stream = ParseInput {
      input: LocatingSlice::new(src),
      state: ParseContext::<()> { diagnose: Diagnose::Eager, ..Default::default() },
  };
  let ast = Grammar::parse_file().parse_next(&mut stream)?;
  for e in &stream.state.recovered {
      eprintln!("{}", e.render(src));
  }
  ```

  A **cut** `=>` inside `rule` commits within `rule`: past it no alternative
  of `rule` is tried, and the failure is recovered from like any other, its
  error the one behind the cut. Two failures end the parse here as anywhere: a
  byte that is not UTF-8, and an action that returns `ErrMode::Cut` itself.
  The failure of a parser the grammar does not define is recovered from.
  Where `sync` is never found, `recover` fails as `rule` did.
- **`recover(rule, sync, |error, range| value)`**: the same, and what the
  closure returns is the value of a `rule` that failed. The construct yields
  `rule`'s own type, not an `Option` of it, so a mistake stands in the tree at
  its place:

  ```rust
  # use winnow_grammar::grammar;
  #[derive(Debug, PartialEq)]
  pub enum Stmt { Let(i64), Broken(String, std::ops::Range<usize>) }

  grammar! {
      grammar Block {
          pub block -> Vec<Stmt> =
              "{" xs:recover(stmt, ";", |e, at| Stmt::Broken(e.headline(), at))* "}" -> { xs }
          stmt -> Stmt = "let" n:NUM ";" -> { Stmt::Let(n) }
          NUM -> i64 = n:dec<i64>(digit+) -> { n }
      }
  }
  # use winnow::{stream::LocatingSlice, Parser};
  # fn main() {
  # let mut input = winnow_grammar::ParseInput {
  #     input: LocatingSlice::new("{ let 1; let x; }"),
  #     state: winnow_grammar::ParseContext::<()>::default(),
  # };
  # let said = "expected a digit; found unexpected token `x`".to_string();
  # assert_eq!(
  #     Block::parse_block().parse_next(&mut input).unwrap(),
  #     [Stmt::Let(1), Stmt::Broken(said, 9..15)]
  # );
  # }
  ```

  * `error` is a `ParseError`: the failure of `rule`, the best of what it
    found, as at the end of a parse. It names the rules from the one the
    `recover` is written in inward, not those around it, and what the parse
    recorded before `rule` began does not compete with it. Its offset is the
    whole input's, a stream's included, and it carries its line, so
    `render_excerpt()` prints it without the source.
  * `range` is what a span bound with `@` around the `recover` would be: from
    where `rule` began to where the parse goes on, what `sync` matched
    included unless it stands in a `peek`. The closure may read `input`, as an
    action does.
  * It is called only where the parse goes on: not where `sync` is never
    found, nor for the two failures that end the parse. A stream that parses
    an item again with more input calls it again, and keeps the last value.
  * It works in every `Diagnose` mode, `Off` included. The fast pass has no
    error, so where `rule` failed, and only there, `rule` runs once more from
    its start with the diagnosing engine: **the actions of an item that failed
    run twice**, what they write to the state or emit included. An item that
    matches costs what it does without the closure.
  * `ParseContext::recoveries` counts these too; `recovered` holds their
    errors under `Diagnose::Eager`, as those of a plain `recover`.
- **`par_fold(rule, init, step, merge)`**: `fold` plus a merge, over a `#[frame]`
  rule — see **Frames and parallel parsing** below.
- **`fold(rule, init, step)`**: Repeats `rule` zero or more times (bounded by
  `min` and `max`, below), threading an accumulator instead of collecting.
  `init` is called once to build the starting value; `step` receives
  `(accumulator, item)` and returns the next accumulator.

  Use it wherever `rule*` would build a `Vec` you only intend to reduce — the
  collection is the memory cost on large inputs, not the parse. A data file with
  millions of records is summarised in constant space:

  ```rust
  # use winnow_grammar::grammar;
  # fn main() {
  grammar! {
      grammar Records {
          // (count, total) for the whole input; no Vec is ever built.
          pub summary -> (usize, i64) =
              s:fold(record, || (0usize, 0i64),
                     |acc: (usize, i64), v: i64| (acc.0 + 1, acc.1 + v))
              -> { s }

          rule record -> i64 = ident "=" v:i64 -> { v }
      }
  }
  # }
  ```

  Like `rule*`, a fold without `min` matches zero occurrences, so it succeeds
  on empty input and yields the initial accumulator. Bindings inside `rule`
  are consumed by `step` and do not escape to the surrounding action.

  After `step`, a fold takes three named arguments, in any order:

  - **`sep = pattern`**: a separator between two items, `fold(item, init, step,
    sep = ",")` for `1, 2, 3`. It is taken only together with the item after
    it, so a trailing separator (`1, 2,`) is left to what follows the fold.
  - **`min = n`**: at least `n` items. With fewer, the fold fails where the
    next item should have started, with that item's error.
  - **`max = n`**: at most `n` items. After the `n`-th item the fold stops,
    and the rest is left to what follows.

  `min` and `max` also take a computed bound: a Rust expression over a value
  (a binding written earlier in the same sequence, or a rule parameter - see
  *Values: arguments, bounds and guards*), of any integer type, as the bounds
  of `x{lo, hi}` take it. A counted list is
  `n:usize ":" v:fold(item, init, step, min = n, max = n)`.
  A computed bound is evaluated once, where the parser reaches the fold, and
  read as a repetition bound is: the fold takes `k` items with
  `min <= k <= max`, and a bound below zero is below every `k`. So a computed
  `min` below zero is no minimum, a computed `max = 0` takes no item, and a
  computed `max` below zero or below the `min` - computed or literal - lets no
  `k` through: the fold fails where it stands, as a backtrack, so the next
  alternative is tried. With both sides literal, `max = 0` and a `min` above
  the `max` are refused where they are written.

  ```rust
  # use winnow_grammar::grammar;
  # fn main() {
  grammar! {
      grammar Lists {
          // One to three numbers, a comma between two.
          pub list -> Vec<i64> =
              v:fold(item, Vec::new, |mut v: Vec<i64>, i: i64| { v.push(i); v },
                     sep = ",", min = 1, max = 3)
              -> { v }

          item -> i64 = n:i64 -> { n }
      }
  }
  # }
  ```

  The fold in place takes them too; `par_fold` takes none of them, since a
  frame is cut between items. Under `#[stream]` and `#[stream(each)]` they work
  as in memory, and a stream that ends short of `min` fails with the same error
  at the same place.

## Frames and parallel parsing

A parser reads its input front to back on one core. For a large input that is
the whole cost. A grammar can say the two things that let the input be cut into
pieces and parsed as pieces. The decision record is `docs/adr/adr24-frames-and-bounded-formats.md`.

**Where may it be cut?** A rule marked `#[frame]` is one that can be found
from any offset by scanning to the next **boundary** — the literal it ends in,
or the one named in `#[frame(boundary = "\n")]`:

```rust
# use winnow_grammar::grammar;
# fn main() {
grammar! {
    grammar Measurements {
        // Up to `;` - or to the end of the frame, whichever is first. Under a
        // frame the terminator must cover the boundary, and it says so:
        // `frame_end` is the boundary of the frame this rule is reached from,
        // written once in the attribute and referenced here.
        NAME -> &'a str = s:until(";" | frame_end) -> { s }

        #[frame(boundary = "\n")]
        pub MEASUREMENT -> (&'a str, i32) =
            name:NAME ";" temp:i32 frame_end -> { (name, temp) }

        pub FILE -> i64 =
            s:par_fold(MEASUREMENT, || 0i64,
                       |acc: i64, (_, t): (&str, i32)| acc + t as i64,
                       |a: i64, b: i64| a + b)
            -> { s }
    }
}
# }
```

**This is checked, not believed — and never repaired.** Cutting at the next
boundary is only right if the boundary cannot occur *inside* a frame. Every
rule reachable from the frame rule is walked, and what consumes input is one
of two cases:

- **Safe:** a literal without the boundary in it; a built-in whose alphabet
  cannot include it (`digit1`, `ident`, …); lookahead, which consumes nothing;
  a wrapper that is a map over its argument — `intern(p)`, `text(p)`,
  `dec<T>(p)` — which is judged by that argument, checked on its own, and not
  by itself; an `until(…)` whose terminator **covers** the boundary — one of its
  alternatives is `frame_end`, the boundary literal itself (or a prefix of
  it), or `line_ending` for a newline boundary.
- **Rejected**, with the rule and pattern named: a literal that contains the
  boundary (a quoted-string rule that allows `"\n"` — CSV with quoted newlines
  is the classic case); a built-in that can consume it (`any`, `multispace0`);
  a **syntactic (lowercase) rule**, whose implicit whitespace is `multispace0`
  and eats newlines; an `until(…)` that does not cover the boundary — the
  message says what to add; and `recover(…)`, whose skip cannot be kept
  inside a frame. Recover per frame with an alternative instead:
  `(item | until(frame_end)) frame_end`.

Nothing here changes what a pattern means. `until(";")` consumes up to the
next `;` wherever it is written; inside a frame that is a mistake, and the
checker says so. The parser generated for a rule is the same whether or not a
frame reaches it.

**`frame_end`** is a built-in that stands for the boundary of the frame the
rule is reached from: as a parser it matches the boundary, as an alternative
of an `until` terminator it covers it by construction. It resolves statically
— a rule that writes it must be reached from a frame, and from frames of one
boundary only; both are compile errors otherwise. Writing the literal instead
(`until(";" | "\n")`) is allowed and means the same; `frame_end` keeps the
boundary in one place.

A frame must **end in its boundary** — `frame_end`, the literal, `line_ending`
for a newline boundary, `eof`, or a group of those — so that every frame ends
exactly at a boundary and the piece that finds a frame's end is the one that
owns it. A bare `#[frame]` infers the boundary from a trailing literal; a
frame ending in `frame_end` names it in the attribute.

`#[frame(boundary = "\n", unchecked)]` skips the walk: you assert the
invariant, as with `unsafe`, and the word is there to grep for. It is the
escape hatch for the formats the check cannot see through yet (below).

**How do two pieces combine?** `par_fold(rule, init, step, merge)` is `fold`
plus the merge, and requires `rule` to be a frame. It must be the whole body of
its rule: nothing before or after it, since a prefix or suffix would belong to
no piece. For the same reason its rule skips **no whitespace at all** - not at
its entry, not at its start, not between frames - unlike every other rule, and
whether its name is upper- or lowercase: the parser runs once per piece, and
whitespace skipped there would be skipped at every cut rather than once at the
start of the input. A frame that begins with a space keeps the space;
whitespace-only text between two frames is a failure, in pieces and in one go
alike.

**Where the check stops.** It reasons about what the grammar says. A parser it
cannot see into — a hand-written one reached by path (`super::word`), an
`extern rule`, or any bare name in a grammar with a glob `use …::*` — is not
walked, because whether it can consume the boundary is a fact about Rust the
grammar does not contain. **For those the guarantee is yours, not the
checker's:** a `par_fold` over a frame that reaches one is exactly as sound as
that parser is. There is no key to declare it safe, because such a key would
read like a checked claim while being an unverifiable promise; `unchecked` on
the frame already says "the author asserts this", and says it greppably.

A rule that only `peek(…)`/`not(…)` reaches is not checked against the
boundary: lookahead consumes nothing, so nothing it contains can carry the
parser past one.

**What is generated.** The grammar gets, next to the parsers:

- `frames_<RULE>(input, n) -> Vec<Range<usize>>` on a frame rule and on a
  `par_fold` rule: the byte ranges of `n` pieces. The input is divided into
  `n` equal byte ranges blind; every piece but the first then moves its start
  to just past the first boundary at or after that point, and ends where the
  next piece starts. Every frame lies in exactly one piece; a frame longer than
  a piece leaves the pieces after it empty; input without a trailing boundary
  keeps its last frame; every range is a UTF-8 character boundary, because a
  valid UTF-8 boundary can only match at one.
- `merge_<RULE>(a, b)` on a `par_fold` rule: the merge it was given.
- `parse_<RULE>_pieces(input, new_context, how)` on a `par_fold` rule: the
  driver. It cuts, parses every piece with `parse_<RULE>()` under a context
  from `new_context`, merges first piece first, and reports a failing piece's
  error at its offset in the whole input. `how` is
  `winnow_grammar::rt::Parallelism`:

  | `how` | what runs |
  |---|---|
  | `Parallelism::Off` | no cut, one parse — the same as `parse_<RULE>()` |
  | `Parallelism::Pieces(n)` | `n` pieces |
  | `Parallelism::Auto` (default) | one piece per available core |

  With the crate's `rayon` feature the pieces run on rayon's global thread
  pool (size it with `rayon::ThreadPoolBuilder`); without it the same driver
  runs them in sequence — the same cut and the same answer, which is what lets
  a test check the split without threads.

```rust,ignore
use winnow_grammar::{rt::Parallelism, ParseContext};

let context = ParseContext::<()>::default();
let total = Measurements::parse_FILE_pieces(&input, &context, Parallelism::Auto)?;
// or, with an executor of your own: frames_FILE + parse_FILE() + merge_FILE
```

The sequential `parse_FILE()` over the whole input gives the same answer, which
is what `tests/frames_test.rs` asserts — on inputs it accepts and on inputs it
rejects.

**Every piece parses with a clone of the context**, so the interner inside it
is shared and symbols from two pieces mean the same thing. That is the plain
call above, and it needs no thought.

`parse_<RULE>_pieces_with` is the other answer: it *builds* a context per piece
from a closure you give it, for a `user_state` that has to start empty in every
piece - a slot table whose numbers are the piece's own, an accumulator that
must not be copied. For that workload it is the ordinary entry point, not an
exception:

```rust,ignore
let totals = Measurements::parse_FILE_pieces_with(
    &input,
    || ParseContext::with_state(Table::default()),
    Parallelism::Auto,
)?;
```

Note what that closure decides. A context built fresh per piece has a fresh
*interner* too unless you clone one in, and symbols from two pieces are then
not comparable: two different words can share an id, one word can have two,
and nothing fails. Clone an interner into the closure when symbols leave their
piece:

```rust,ignore
let interner = InternerContext::new();
let make = { let interner = interner.clone(); move || ParseContext::with_state_and_interner(Table::default(), interner.clone()) };
```

The same is true of anything else keyed per piece: a table's slot numbers are
its piece's, exactly as symbols are their interner's. And a merge cannot repair
it - `merge` is handed two values, and by then the piece's context is gone. So
a number that has to mean something in another piece comes from something the
pieces share:

```rust,ignore
// A table shared by every piece, the way the interner is shared - the slots
// are then global, at the price of the lock.
let table: Arc<Mutex<Table>> = Arc::default();
let make = { let table = table.clone(); move || ParseContext::with_state(table.clone()) };
```

The alternative - a table per piece, merged by name - is faster and is not
expressible today; `docs/adr/adr21-merging-across-pieces.md` says what it would
take. `tests/shared_interner_test.rs` shows both halves of the interner case
side by side.

**Reading from a stream.** A `par_fold` rule also has a reader, for input
that arrives from a `std::io::Read`: see *Reading from a stream* below.

**What a frame cannot say yet.** A boundary is a byte string. A format whose
cut points need more than a search — CSV with quoted newlines (quote parity),
records recognisable by how they *start*, escaped boundaries, a scanner of
your own — is not expressible, and `unchecked` is the way to parse it until it
is. The attribute is a keyed list so that each of those is another key when it
comes (`quote = …`, `start = …`, `escape = …`, `scan = …`); the positional
forms `#[frame = "\n"]` and `#[frame("\n")]` are rejected for that reason.

## Reading from a stream

Every entry point above takes the whole input as a `&str` or `&[u8]`. Input
that arrives from a `std::io::Read` - a pipe, a socket, a file larger than
memory - can be parsed in memory that stays bounded however long it is, and
the answer is the one the parse of the whole input in memory gives: the same
value, or the same error at the same offset. There are two ways, and which
one a grammar gets depends on what it says about its input. The decision
record is `docs/adr/adr27-streaming-input.md`.

| | `par_fold` reader | `#[stream]` reader |
|---|---|---|
| for | records a byte search finds: lines, `;`-terminated rows | items only the grammar can find: YAML documents, the entries of one large JSON array, a sequence at the top of a YAML document |
| the grammar | a `par_fold` over a `#[frame]` (above) | a `#[stream]` rule that reaches a `fold` |
| generated | `parse_<RULE>_reader`, `parse_<RULE>_reader_with` | `parse_<rule>_reader` |
| parallel | yes, per block (`Parallelism`) | no |
| cost | about 15-25 % over `_pieces` in memory | about 15 % on every parse of the grammar, a third more when read |
| context | cloned (or built) per piece | one, yours, `&mut` |

Both are sized by `rt::Reading::new(block, max_frame)` (or
`Reading::default()`): `block` is the size of a read (1 MiB by default),
`max_frame` the bound on memory (16 MiB by default) - the buffer holds at
most about `max_frame` plus one block. `Reading` is not exhaustive: make it
with `new` or `default` and set what differs. Its third field, `buffers`,
is read by `parse_<rule>_reader_each_held` alone (*Keeping items past
their turn*, below); `read_on` is a `#[stream]` reader's, below. What the
parse returns outlives the block it was read from, so the result type must not
borrow the input (`'a`): copy what you keep, or `intern(…)` it.

### Records cut at a boundary: the `par_fold` reader

A `par_fold` rule whose type does not borrow the input also gets
`parse_<RULE>_reader(reader, &context, how, reading)` and
`parse_<RULE>_reader_with(reader, new_context, how, reading)`, the readers of
`_pieces` and `_pieces_with`. Nothing in the grammar changes:

```rust,ignore
use winnow_grammar::rt::{Parallelism, Reading};

let file = std::fs::File::open("measurements.txt")?;
let totals = Measurements::parse_FILE_reader(file, &context, Parallelism::Auto, Reading::default())?;
```

It reads a block, cuts it just past the last boundary in it, parses what lies
before the cut as `_pieces` would (with `how`), and keeps the rest for the
next block; the results are merged in order. More than `max_frame` bytes
without a boundary is an error at the offset where they begin. A text
grammar's bytes are checked as UTF-8 block by block; a bad byte is the error
of `input bytes;` at its offset in the stream. Items are numbered across
blocks, as in memory.

### Items only the grammar can find: `#[stream]`

A format whose items cannot be found by searching for a boundary streams one
item of a `fold` at a time. Mark the rule:

```rust,ignore
grammar! {
    grammar Records {
        #[stream]
        pub doc -> Doc =
            "{" t:title "," body:items(scale = 10) "}" -> { Doc { title: t, count: body.0, sum: body.1 } }
        title -> String = "\"title\"" ":" s:string -> { s.to_string() }
        items(scale: i64) -> (usize, i64) =
            "\"items\"" ":" "["
            r:fold(entry(scale = scale), || (0usize, 0i64), |(n, s): (usize, i64), v: i64| (n + 1, s + v))
            "]" -> { r }
        entry(scale: i64) -> i64 = n:i64 ","? -> { n * scale }
    }
}

let mut context = ParseContext::<()>::default();
let doc = Records::parse_doc_reader(std::io::stdin(), &mut context, Reading::default())?;
```

`parse_<rule>_reader(reader, &mut context, reading, params…)` holds about
`max_frame` bytes past the start of the current item, plus a block. `context`
is the parse's: its diagnose mode is used, and its user state and recoveries
are there afterwards. The reader parses the whole input: what follows the
rule is an error, `expected end of input`, as `Parser::parse` reports it in
memory. The rule's parsers in memory (`parse_doc()`) are generated as before
and give the same answers.

**The path.** The rule holds the `fold`, or holds one call of a rule that
does, and so on down. Every rule on that path has one alternative, no
generics, and no span or label over its body: nothing may be open around an
item once its step has run. The item is a call of a rule of the grammar, and
its value may borrow the input - the fold's step runs while the item is
there. The fold's value is for the action only. A value that is bound before
the call the path continues in and used after it, or bound after it and used
by the action, is kept from one block to the next, so its type must be known -
a rule's declared type, or a built-in of fixed type (`ident`, `u32`,
`dec<T>(…)`, `count(…)`) - and must not borrow the input; so must the path's
parameters and return types. The compiler says which of these a rule breaks,
and why.

`tests/stream_yaml_test.rs` has both YAML cases: a stream of many documents,
and one document whose top is a long sequence, three rules down with its
indentation passed as an argument.

**What it costs.** A grammar with a `#[stream]` rule notes, at every parser,
whether the parse touched the end of what it was given (below), and gives up
the indexed runs of fixed-shape elements: about 15 % on a parse in memory,
paid by such a grammar only - a grammar without `#[stream]` generates what it
always did. Reading adds about a third over the parse in memory on short
items. `benches/stream.rs` and ADR 27 §5 have the numbers.

**Things to know.**

- How it works: an item is parsed over what has arrived. If the parse touched
  the end of that - it could have gone differently with more input - the
  result is thrown away, more is read, and the item is parsed again. A user
  state of size 0 (`()`) makes that free. Any other user state makes the
  reader fill its window to `max_frame` before each window of items instead,
  so an item is parsed once and an action runs once - unless the diagnose mode
  is `Replay`, which copies the state per item; use `ReplayInPlace` for a
  large state.
- An item that needs to look further ahead than `max_frame` is an error that
  says so; raise `Reading::max_frame`.
- An item longer than a block is parsed again only once as much again as it
  spans has arrived (or the window is full, or the input ends): a long line
  through a pipe, which hands over 64 KiB a read, is parsed a handful of
  times, not once per read. For a sender that sends such an item and then
  waits for an answer - a request and its reply over one connection - set
  `Reading::with_read_on(false)`: the stream would otherwise wait for bytes
  that only come after the reply. An item of at most a block is parsed again
  after every read either way, so a line typed at a terminal is handed over
  as it ends.
- Spans bound with `@` are positions in the whole stream.
- A hand-written parser has two duties of its own: see below.

### Seeing the items as they come: `#[stream(each)]`

The fold's step is grammar text: it sees the accumulator and the item, not
the caller. A caller that wants each item - to filter, to write it somewhere,
to stop at the first match - marks the rule `#[stream(each)]` and gets, next
to `parse_<rule>_reader`,

```text
fn parse_<rule>_reader_each<__WgS, __WgB>(
    reader: impl Read,
    context: &mut ParseContext<__WgS>,
    reading: Reading,
    params…,
    each: impl FnMut(&Item) -> ControlFlow<__WgB>,
) -> Result<ControlFlow<__WgB, T>, ParseError>
```

`each` sees every item of the fold once, in order, as it is taken and before
the fold's step takes it - also where a failure makes the parse diagnose
again. The fold runs as it always does, so the grammar means what it means
without `each`: write a fold that keeps little (a count, `()`) when the items
go to the caller. `Break(b)` ends the parse at that item with `Ok(Break(b))`:
nothing after it is read, and nothing after it is checked. A parse that reads
to the end is `Ok(Continue(value))`, or the error `parse_<rule>_reader` gives.
The item is lent: it may borrow the input, and what is kept is copied.

```rust,ignore
grammar! {
    grammar Manifests {
        #[stream(each)]
        pub stream -> usize = n:fold(document, || 0usize, |n: usize, _d: Doc| n + 1) eof -> { n }
        // …
    }
}

let found = Manifests::parse_stream_reader_each(file, &mut context, Reading::default(), |d: &Doc| {
    if d.kind == "Secret" { ControlFlow::Break(d.name.clone()) } else { ControlFlow::Continue(()) }
})?;
```

Only a rule marked `each` gets the second function, so a grammar that does not
ask pays nothing for it, not even in compile time.

**An iterator.** Put the reader on a thread of its own and hand the items
through a bounded channel; a receiver that is dropped stops the parse:

```rust,ignore
let (tx, rx) = std::sync::mpsc::sync_channel(64);
std::thread::scope(|s| {
    s.spawn(|| {
        let mut context = ParseContext::<()>::default();
        Manifests::parse_stream_reader_each(file, &mut context, Reading::default(), |d: &Doc| {
            match tx.send(d.clone()) {
                Ok(()) => ControlFlow::Continue(()),
                Err(_) => ControlFlow::Break(()),   // the receiver is gone
            }
        })
    });
    for doc in rx.iter().take(10) { /* … */ }
});
```

The items cross threads, so they are owned and `Send`, and so is the user
state. `tests/stream_each_test.rs` does exactly this.

### Reading in a task: `#[stream(async)]`

A source that is awaited - a socket of an async runtime, a body that
arrives in pieces - is read without a thread of its own when the rule is
marked `#[stream(async)]` (or `#[stream(each, async)]`). Next to
`parse_<rule>_reader` (and `parse_<rule>_reader_each`) it gets

```text
async fn parse_<rule>_reader_async<__WgS>(
    source: impl rt::AsyncRefill,
    context: &mut ParseContext<__WgS>,
    reading: Reading,
    params…,
) -> Result<T, ParseError>

async fn parse_<rule>_reader_each_async<__WgS, __WgB>(
    source: impl rt::AsyncRefill, context, reading, params…,
    each: impl FnMut(&Item) -> ControlFlow<__WgB>,
) -> Result<ControlFlow<__WgB, T>, ParseError>
```

`rt::AsyncRefill` is one method, the awaited twin of `Read::read`: no
dependency on a runtime, any executor drives it.

```rust,ignore
use winnow_grammar::rt::{AsyncRefill, Reading};

struct Conn(/* the runtime's socket */);

impl AsyncRefill for Conn {
    async fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        // the runtime's read: `Ok(0)` is the end, `Interrupted` is asked again
    }
}

let doc = Records::parse_doc_reader_async(conn, &mut context, Reading::default()).await?;
```

Only the reads are awaited: the steps between two reads parse what has
arrived, as the blocking reader's do. A step that would need a byte not yet
read stops, is rolled back, and is parsed again once the read is awaited, so
the value and the errors are those of `parse_<rule>_reader` and of the parse
in memory, however the input is cut.

* The future is `Send` where the source, the user state, the parameters and
  `each` are, so a multi-threaded executor may move it between threads. For
  that the arguments of the rules on the stream's path and of the fold's
  items must be `Send` under `#[stream(async)]` (an `Rc` there does not
  compile); a plain `#[stream]` asks nothing of them.
* Only a rule marked `async` gets these functions: a plain `#[stream]`
  generates what it did, and its blocking entries cost what they did.
  `parse_<rule>_reader_each_held` has no async twin.

`tests/stream_async_test.rs` checks every cut of its inputs against the
parse in memory.

### Values from any action: `emit`

`each` sees the items of the fold at the top. A value that is found deeper -
an event inside a document, a warning about one entry - can be handed to
`each` from the action where it is found, whatever rule that is:

```rust,ignore
grammar! {
    grammar Events {
        #[stream(each)]
        pub log -> usize = n:fold(record, || 0usize, |n: usize, _e: Event| n + 1) eof -> { n }
        record -> Event = h:header b:body -> { Event::Record(h, b) }
        field -> Field = k:key "=" v:value -> {
            if v.is_deprecated() {
                _state.emit(Event::Warning(format!("{k} is deprecated")));
            }
            Field(k, v)
        }
        // …
    }
}
```

`_state.emit(value)` takes a value of the item type, the type `each` takes.
It reaches `each` once the step whose parse emitted it is taken: a value
emitted inside an item comes before that item, one from before the fold
(the prefix) before the first item, one from the rule's own action after the
last. A step the stream runs again - after a refill, to diagnose an error -
emits again, and only what the step that is taken emitted is handed on, so
`each` sees every value once. `Break` on an emitted value ends the parse
there, as `Break` on an item does.

* What is emitted is the item type with its lifetimes: an emitted item may
  view the input as an item does (`&'a str`), for as long - one turn of a
  reader, the whole parse of an input in memory - with no copy and no count.
  A value of another type does not
  compile. A grammar whose `#[stream(each)]` rules have different item types
  cannot emit from a rule both reach.
* In a grammar with a `#[stream(each)]` rule, `_state` is a
  `winnow_grammar::Act` over the input's context: it reads and changes the
  context as `&mut ParseContext` does, and its `emit` reaches the step's
  sink. An emit through the context itself (`Ctx::cx_mut(&mut input.state)`)
  panics during an `_each` parse, where it would be lost.
* Outside the `_each` entries - in memory, from `parse_<rule>_reader`,
  in a rule no stream calls - `emit` does nothing and returns `false`. A
  grammar without `#[stream(each)]` generates the code it generated before.
* Inside an item an emit is what a write to the state is (*What
  backtracking does to it*): a branch that emits and then loses has still
  emitted, once its item is taken. Where a lost branch must not count,
  return the value and emit it from the action of the rule that chose.

`tests/stream_emit_test.rs` and `tests/stream_each_test.rs` check this;
`docs/adr/adr28-emit-sink.md` is the record.

### Keeping items past their turn: `_reader_each_held`

An item `each` sees views the reader's buffer for that call only. To keep
one longer - to send it to another thread, or to hold it until later -
without copying it, use `parse_<rule>_reader_each_held`. Its `each` gets a
`rt::Hold` beside every item, and `hold.keep(item)` is a
`rt::Kept<<rule>_item>`: the item with a count on the buffer it views.
`kept.get()` reads the item for as long as the `Kept` lives. A `Kept`
stays on the parse's thread; `kept.send()` makes it a
`rt::Sent<<rule>_item>`, `Send` where the item is, for another thread.
With items that view the input, `Doc<'a>` here:

```rust,ignore
use std::ops::ControlFlow;
use winnow_grammar::rt::{Reading, Sent};

let (tx, rx) = std::sync::mpsc::channel::<Sent<Manifests::stream_item>>();
let worker = std::thread::spawn(move || {
    for doc in rx {
        index(doc.get());      // views the input, nothing was copied
    }
});
Manifests::parse_stream_reader_each_held(file, &mut context, Reading::default(), |d: &Doc<'_>, hold| {
    tx.send(hold.keep(d.clone()).send()).unwrap();
    ControlFlow::<()>::Continue(())
})?;
drop(tx);
worker.join().unwrap();
```

`<rule>_item` is the rule's item type over the lifetime of the input it
views; the item type must be covariant in that lifetime (any type built of
references, slices, `Vec`s and enums of them is). Only a kept item costs
anything - one atomic count; an item not kept costs what it does in
`_reader_each`. The stream does not write into what a kept item views: it
reads on past it, and when its buffer is full goes on in another, copying
only the step it had not finished.

The items may hold `reading.buffers` buffers the stream is done with (4 by
default, `Reading::with_buffers`). While they hold that many and the
stream needs another, the parse **waits** until a `Sent` is dropped on
another thread: that is backpressure, and the answer of the parse does not
depend on how fast that thread is. Where the items `Kept` on the parse's
own thread hold every buffer that could come back, waiting would be for
good: the parse **fails** instead, with an error that says so - keep
fewer, send them, or raise `buffers` to what you keep. Exactly: the kept
items may view at most `buffers` buffers besides the one being read into,
and each buffer takes in at least half a block of input of its own, so
keeping on the parse's thread only items that began within
`(buffers - 1) * block / 2` bytes before the item just shown never fails.
`docs/adr/adr29-held-items.md` is the record.

### Text an action makes: `shelve`

An item views the input. An action that makes text of its own - a value
with its escapes decoded, a name put together - and wants an item to view
*that* hands it to the stream with `_state.shelve(text)`: the text is kept
beside the input the step reads, and what comes back is a view of it with
the input's lifetime. An item built from it - emitted, or the rule's value
- views it as it views the input, several items the same text, and nothing
is copied:

```rust,ignore
grammar! {
    grammar Tags {
        #[stream(each)]
        pub doc -> usize = n:fold(tag, || 0usize, |n: usize, _t: &str| n + 1) eof -> { n }
        tag -> &'a str = k:raw_ident "=" v:until(";") ";" -> {
            match _state.shelve(percent_decode(v)) {
                Ok(text) => {
                    for word in text.split(' ') {
                        _state.emit(word);      // views the decoded text
                    }
                    text
                }
                Err(_) => k,                    // not an `_each` parse
            }
        }
    }
}
```

The text lives as long as the items that may view it:

* `parse_<rule>_reader_each_held`: beside the buffer the step reads, and
  freed with it. An item kept with `hold.keep` - on this thread or sent to
  another - keeps the text with the count it takes on that buffer anyway;
  there is no count of its own;
* `parse_<rule>_reader_each`: for the turn - it goes at the next read;
* `parse_<rule>_slice_each`, `parse_<rule>_str_each`: for the parse.

Every other parse gives the text back, `Err(text)`: `parse_<rule>` in
memory, whose items may outlive the call, and the entries without `each`,
where an emit goes nowhere either. So does an action between two steps (the
stream rule's own, a rule of its path), whose values view no input. A text
is never moved once it is kept, so its views stay valid while more is
kept; a step the stream parses again shelves again, and what the first
attempt kept goes with the rest. A grammar whose actions do not name
`shelve` generates the code it did. `tests/stream_shelve_test.rs` checks
this; `docs/adr/adr30-shelved-text.md` is the record.

### A broken record: `recover` in the item

A stream of many records should usually go on past a broken one. That is
`recover(…)` inside the item, as anywhere else:

```rust,ignore
#[stream]
pub records -> usize = n:fold(record, || 0usize, |n: usize, r: Option<Rec>| n + r.is_some() as usize) eof -> { n }
record -> Option<Rec> = r:recover(entry, "\n") -> { r }
```

The reader agrees with the parse in memory here too: the value,
`context.recoveries`, and - under `Diagnose::Eager`, which is what keeps the
errors - `context.recovered`, at their offsets in the stream. The skip to the
sync point is part of the item, so it must fit `max_frame`; one that does not
is the error that says so. For YAML's documents the sync point is the next
marker: `recover(document, peek(("---" (" " | "\n"))))`.

An item may commit with `=>` for its better messages: a cut inside `recover`
commits within its rule, and the record is skipped (see `recover` above). With
a closure, `recover(entry, "\n", |e, at| Rec::Broken(e, at))`, the item says
what was wrong with the record, at its place in the stream. An
`until(t; keep: n)` may not stand in there, since the skip starts where the
item began and the stream may have dropped part of it (ADR 31).

### Errors of a stream

An error of a reader is at its offset in the whole stream. `render(source)`
needs the input, which a stream no longer has; the error carries the line it
is on instead, taken while it was still in the buffer, and
`render_excerpt()` prints it as `render(source)` would have:

```rust,ignore
match Records::parse_doc_reader(file, &mut context, Reading::default()) {
    Ok(doc) => use_it(doc),
    Err(e) => eprintln!("{}", e.render_excerpt()),   // line, column, the line, the caret
}
```

`e.offset` and `e.headline()` are there as always; the excerpt itself is
`e.excerpt` (`line`, `column`, `text`, `truncated`). A `#[stream]` reader
keeps at most 256 bytes of a line before what it still needs, for the
excerpt: an error on a line that began further back shows the line from
the oldest byte still held, with `truncated` set (rendered with a leading
`…`), and its column counted in bytes from the line's real start. A long
line costs no memory and no move for its excerpt.

**Offsets instead of lines.** To keep the line number, a stream counts the
newlines in every byte it drops - one more pass over the input. A context
with `positions: Positions::Offsets` skips it; the parse, the items and the
failures stay the same, and only the message changes: it names the byte
offset from the start of the input, with the column and the line under it
in a blank gutter.

```rust,ignore
let mut context = ParseContext::default().with_positions(Positions::Offsets);
match Records::parse_doc_reader(file, &mut context, Reading::default()) {
    Ok(doc) => use_it(doc),
    // expected `,`; found unexpected token `x` at byte 13, column 6
    //      |   ab x
    //             ^
    Err(e) => eprintln!("{}", e.render_excerpt()),
}
```

The excerpt's `line` is then 0 - not known - and `render_excerpt()` says the
offset by itself. In memory, `render_offsets(source)` renders an error the
same way; `render_as(source, positions)` and `render_excerpt_as(positions)`
take the choice as a value. Every reader honours it: `#[stream]` readers,
held readers and the `parse_<rule>_reader` of a `par_fold` rule.

### Hand-written parsers in a stream grammar

An `extern rule` (or a parser reached by path) is called like every other
parser, and in a `#[stream]` grammar it is wrapped like every other: the
generated code notes that the parse touched the end when the parser stopped -
or failed where it began - within `k` bytes of the end of its input. `k` is
the furthest the grammar's own parsers look: its longest literal, and up to 8
bytes for its built-ins (a float's `infinity`). For most hand-written parsers
that is all, and nothing is to be done.

Its signature takes the context type as a parameter, `C: Ctx`, and reads the
input as `ParseInputOf<'a, C>` (`ParseBytesOf` under `input bytes;`): a
stream lends its context to a step (`C` is `&mut ParseContext`), the parse in
memory holds it (`C` is `ParseContext`, `ParseInputOf<'a, ParseContext<S>>`
is `ParseInput<'a, S>`). The context is `i.state.cx()` / `i.state.cx_mut()`.
A grammar without a `#[stream]` rule takes `ParseInput` as before.

Two cases need a line of code:

**1. A parser that decides further away calls `rt::touch`.** A parser that
looks past where it stops by more than `k` bytes, or fails because of
something it did not find further on - a search for a closing delimiter, a
scan to the next keyword, a parser that peeks ahead at a whole token - must
say so when it reached the end of its input without deciding:

```rust,ignore
use winnow_grammar::{rt, Ctx, ParseInputOf};

/// `/* … */`
fn comment<'a, C: Ctx>(i: &mut ParseInputOf<'a, C>) -> Result<&'a str, ParseError> {
    let rest: &str = &i.input;
    let Some(body) = rest.strip_prefix("/*") else {
        return Err(ParseError::from_stream(&i.input).add_expected("a comment"));
    };
    match body.find("*/") {
        Some(n) => Ok(i.next_slice(2 + n + 2)),
        None => {
            rt::touch(i); // searched to the end: more input might close it
            Err(ParseError::from_stream(&i.input).add_expected("a closed comment"))
        }
    }
}
```

Without the `touch`, a comment that the end of a block cuts in two is read as
no comment at all, and the reader answers what the parse in memory does not -
not an error that says so, a different result. In a grammar without
`#[stream]`, `touch` does nothing that matters, so a parser can call it
regardless of where it is used.

The rule of thumb: ask what the parser would do if its input ended one byte
later than it does now. If the answer can differ, and the place it looked at
last is more than `k` bytes from where it stopped (or, failing, from where it
began), call `touch` when it saw the end.

**2. A position taken by hand is in the step's input.** The reader parses a
window of the stream, so `i.current_token_start()` and the like count from the
window's start. `rt::span_at(i, range)` moves a range to the stream's
positions; spans bound with `@` already are.

**Test it.** Read the input a byte at a time and compare with the parse in
memory: every item then begins its first try cut short, which is where a
missing `touch` shows. `tests/stream_extern_test.rs` does exactly that, with
and without the `touch` above.

## A limit on nesting: `#[depth]`

A rule that reaches itself - `value` through `array`, `expr` through a
parenthesis - goes one call deeper with every level of its input, and an
input nested deep enough overflows the stack. `#[depth]` on a rule gives its
entry points a second copy that takes a limit:

```rust
# use winnow::{stream::LocatingSlice, Parser};
# use winnow_grammar::{grammar, ParseInput};
grammar! {
    grammar Lists {
        #[depth]
        pub list -> usize = "[" xs:item* "]" -> { xs.into_iter().max().unwrap_or(0) + 1 }
        item -> usize = n:list -> { n } | digit1 -> { 0 }
    }
}

// At most 500 levels; `parse_list()` has no limit.
let input = ParseInput::<()> {
    input: LocatingSlice::new("[[1]]"),
    state: Default::default(),
};
assert_eq!(Lists::parse_list_depth(500).parse(input).unwrap(), 2);
```

* Beside `parse_<rule>` stands `parse_<rule>_depth(depth, …)`, and beside
  every `parse_<rule>_…` a reader, slice or piece function takes, the same
  with `_depth`, whose `depth` comes after its context:
  `parse_<rule>_reader_each_depth(reader, &mut context, depth, reading, each)`.
* **A level is a rule that reaches itself**, from where it is entered until it
  is left, whichever rule of its cycle it is: `[[1]]` above is four, `list`,
  `item`, `list`, `item`. A rule that was only tried is none, and a
  left-recursive rule is a loop: `1+1+1` is one `sum`, however long.
* **One level more is an error where it begins**, `nested more than 500 levels
  deep, the limit that `depth: 500` sets`. It ends the parse: no alternative,
  repetition or `recover(…)` goes on past it.
* A stream counts from each step, so an item has the whole limit to itself, and
  a `par_fold` from the start of each piece.
* An entry without `_depth` does not count and is compiled without the count.

## Error Messages

Every generated parser reports failures as `winnow_grammar::ParseError`. The
message names what was expected, what was found, where, and in which rules:

```text
expected one of: `&`, identifier; found unexpected token `)` at line 1, column 9
in ty
in arg
in item 1
in decl
```

How the message is chosen, in this order:

1. **Progress** — of two failing branches, the one that got further wins.
2. **What the grammar required**, at the same position — an expectation the
   grammar *insisted* on outranks one it would merely have accepted. A
   repetition below its minimum insists; one that has already met it, and an
   `x?`, do not — *unless the attempt got somewhere*. An element that failed
   where it was tried is the ordinary "something else could have gone here";
   one that read tokens and then failed had begun, and what it is missing is a
   requirement however optional the attempt was. (The line is drawn past the
   whitespace such an element skips first, so a blank does not count as
   getting somewhere.) Among what the grammar merely accepts, the implicit
   whitespace skip ranks last: where the entry rule is a repetition,
   everything is optional, and the reader is looking for the next token and
   not for trivia.
3. **How long each has been open**, between two requirements — the one whose
   attempt started earlier is the structure the reader is inside, and the other
   is a guess made a token ago. `{ a` at end of input wants the block's `}`,
   not the `(` a call could have had after the name.
4. **Priority** — `fail("…")` beats everything, a labelled alternative beats a
   bare token expectation.
5. Otherwise the expectations are **merged** into `expected one of: …`.

Nothing that loses is thrown away. What was possible but not required is named
under the message:

```text
expected `.`; found unexpected token `x` at line 1, column 5
note: also possible here: `#`, integer literal
in item
in item 3
in doc
```

Whitespace is the one thing left out of that note, and it is left out for a
reason that holds generally: **an expectation is worth reporting only if
satisfying it can move the parse past this position.** The skip is greedy, so
at this offset it has already taken all the whitespace there was, and adding
more only moves the same failure to offset + n. A comment form stays — a `/`
where `//` belongs is a real mistake.

Failures that an optional (`x?`) or a repetition (`x*`) discards are remembered:
if the rule later fails at a shallower position, or input is left over, that
remembered reason is reported instead of a generic message.

**What fails inside a `peek(…)` or `not(…)` is not.** A lookahead consumes
nothing and demands nothing — an alternative whose lookahead says no simply
does not apply — so its failure is a test that said no rather than an
expectation of the grammar at that position. Without that,
`peek(("{" digit))`, which tells a repetition bound apart from a brace group,
would report `expected a digit` for every brace group that is not a bound —
and win, because a lookahead is tried one token further along than the thing
that actually belongs there.

**So is what a losing alternative found, when it had begun.** `alt` keeps the
first alternative that matches and drops the errors of the ones before it —
right when they failed where they started, and wrong when a *shorter*
alternative wins over one that read tokens first. `{ a` against
`stmt = name "(" ")" | name "{" "}" | name` parses `a` as a bare name, and
without keeping what the other two found, nothing at all is known about the
position after it.

Tools you have:

- `# "label"` after an alternative names it. If the alternative fails at its
  start, the label becomes the expectation (`expected one of: number, string`)
  instead of the internal token message.
- **`# "label"` between a rule's return type and its `=` names the whole
  rule** — every alternative at once:

  ```rust,ignore
  rule expr -> i64 # "expression" =
        n:i64            -> { n }
      | "(" e:expr ")"   -> { e }
      | "-" e:expr       -> { -e }
  ```

  `x` where an expression belongs now reads `expected expression` instead of
  the three spellings the alternatives could have started with. This is the
  case the per-alternative form cannot reach: a rule with a dozen alternatives
  has a dozen labels and still no name for itself.

  It applies only where the rule failed **at its own starting position**. `(1`
  gets past the `(`, so it was in the middle of a parenthesised expression and
  the message that names the missing `)` is the better one — it stays. The
  whitespace a syntactic rule skips at its start is skipped *outside* the
  label, so a blank before the failure does not stop the label substituting.
- `fail("…")` reports the text verbatim, with high priority.
- `parse_next` returns the bare `ParseError`; `e.render(source)` is the message
  a user should see - the position, **the line it is about with a caret under
  the token**, the note, and the rule stack:

  ```text
  expected `}`; found unexpected token `temp` at line 3, column 5
     3 |     temp: f64,
             ^^^^
  note: also possible here: `,`
  in struct_item
  ```

  A line too long to print is windowed around the position and the cut ends are
  marked with `…`. `.parse()` goes through winnow's own `ParseError`, which
  prints the position and the source line itself.
- `span::caret(source, offset, width)` and `SpanExt::caret(source)` give the
  same two lines for any offset or `@` span, so a diagnostic about a value the
  parse *succeeded* on looks like one about a value it did not.
- The error is a value: `e.expected`, `e.found`, `e.rule_stack`, `e.offset`,
  and `e.also_possible()` for what the note would say.

The contract, one test per point, is in `docs/adr/adr15-diagnostics.md`.

### When the diagnosis is made

None of the above is paid for by a parse that succeeds. Every entry point
first runs a **fast pass** with a zero-sized error type - no expectations,
positions or rule stacks are built - and only a failure is parsed a second
time with the full engine, whose error is then reported. The messages are
the same; the successful parse is cheaper. On a `par_fold` rule the second
pass starts at the item the first one stopped in, so a bad line in a large
file costs one item to explain, not the file.

`ParseContext::diagnose` chooses the mode:

```rust,ignore
let mut ctx = ParseContext::<()>::default();
ctx.diagnose = Diagnose::Off;   // the verdict alone: no second pass, no position
```

| `Diagnose::…` | on failure |
|---|---|
| `Replay` (default) | restore `user_state` from a clone taken before the fast pass, then diagnose |
| `ReplayInPlace` | diagnose on the context as the fast pass left it - no clone, an action that mutates `user_state` runs twice |
| `Off` | no second pass; the error `is_undiagnosed()` and carries no position |
| `Eager` | no fast pass at all: diagnose straight away |

What this asks of a grammar: an action that mutates `user_state` must
tolerate being replayed after a failure - under `Replay` on the restored
state, provided `S::clone` is a snapshot (a state that shares through `Arc`
is not restored by cloning). Interning is idempotent and needs no care. The
reasoning and the contract are in `docs/adr/adr17-lazy-diagnostics.md`.

## Advanced Features

> **How `until` and `recover` skip.** Where the terminator's match is a fixed
> string the skip is a **scan** (via `memchr`: SIMD where the target has it,
> the same word-at-a-time trick in portable code where it does not). Any other
> terminator has to be *tried* at every position, a parser call per character;
> that path yields the same value, it is only slower — and it is slower in
> proportion to the field, so it grows with the input rather than sitting at a
> constant factor. Measured on 2000 rows of `name;digits`: 2.7x with
> eight-character names, 7.3x with forty-character ones.
>
> **A terminator's match is a fixed string when it is** a string or char
> literal; the built-in `line_ending` or `eof` (`until(eof)` is simply the rest
> of the input); `frame_end`, which stands for the enclosing frame's boundary;
> **a lexical rule of your own that matches nothing but literals** — directly
> (`SEP -> () = ";"`), through alternatives (`SEP -> () = ";" | "|"`), or
> through a chain of such rules; or a group of alternatives **all** of which
> are one of these. One alternative that is not drops the scan for the whole
> group.
>
> Two exclusions are worth knowing because neither is visible in the grammar:
>
> * **A syntactic rule does not qualify**, even with the same body. A
>   syntactic rule skips whitespace before its elements, so `sep -> () = ";"`
>   matches `  ;` — it begins where the whitespace begins, not where the
>   literal is, and `until(sep)` therefore stops in a different place than
>   `until(";")` would. That is a difference in *meaning*, not in speed, so it
>   is kept. Name the rule in uppercase (`SEP`) when you want the literal and
>   the fast path.
> * A rule of your own named `line_ending` or `eof` is that rule, not the
>   built-in; it qualifies only under the same conditions as any other rule.
>
> **A character loop is the same scan.** `(not(t) any)*` consumes characters
> up to the first place `t` matches, or to the end — which is `until(t)`
> written out, and the code generator treats it as that: `(not("\"")
> not("\\") any)*` scans for either character instead of making three parser
> calls per character (216 KB: 4.4 µs against 560). It applies where the
> element is one or more `not(…)` followed by the built-in `any`, every `not`
> holds a terminator of the kind above, there are at most three strings to look
> for, the rule is lexical, and the loop's value is not bound — under
> `text(…)` or `dec(…)`, or with nobody naming it. `+` and `{n,}` run their
> first `n` elements as written, so they fail as before. Anything else stays a
> loop and means the same, only slower; a bound loop still collects its
> characters, because that is what its type says.

### Rule Arguments
Rules can accept arguments to pass context or configuration.

```rust
# use winnow_grammar::grammar;
# fn main() {
#     grammar! {
#         grammar Test {
main -> i32 = "start" v:value(offset=10) -> { v }
value(offset: i32) -> i32 = i:i32 -> { i + offset }
#         }
#     }
# }
```

### Values: arguments, bounds and guards

A typed parameter is a **value**, and so is a binding written earlier in the
same sequence. Where a value's name appears, a call argument or a repetition
bound is a Rust expression over it, and `if(…)` tests one. That is what a
format whose structure depends on what it has read needs - YAML's
indentation, a length in front of a payload - and since a value is a plain
argument of the generated function, backtracking needs nothing restored. The
decision record is `docs/adr/adr26-values-in-the-grammar.md`.

```rust
# use winnow_grammar::grammar;
# fn main() {
grammar! {
    grammar Indented {
        WS -> () = "" -> { () }

        // An item, and the items more indented under it, each at the
        // indentation of the first of them.
        pub ITEM(n: isize) -> usize =
            "-" " " until("\n") "\n"
            m:count(" ") if((m as isize) > n) k:ITEM(n = m as isize)
            rest:MORE(m = m)* -> { 1 + k + rest.iter().sum::<usize>() }
          | "-" " " until("\n") "\n" -> { 1 }

        MORE(m: usize) -> usize = " "{m} k:ITEM(n = m as isize) -> { k }
    }
}
# }
```

- **Arguments.** `inner(m)`, `sum(n, k + 1)`, `block(n = m + 1)`: an argument
  that names a value is passed as the expression it is, and the parameter's
  type decides what it must be. A named argument for a typed parameter is a
  value even without one: `c = Ctx::BlockIn`, `n = -1`. A value given to a
  parameter that takes a parser (`p: Rule<T>`) is an error; a pattern that
  uses a value inside it - `text(byte{n})` - is still a pattern. A value shadows
  a rule of the same name.
- **Bounds.** `" "{n}`, `" "{0, n - 1}`, `" "{n,}`, `byte{len as usize}`:
  a brace group after a pattern whose content starts with a value is a bound,
  of any integer type. The repetition takes `k` elements with
  `min <= k <= max`, and a bound below zero is below every `k`, so
  `{0, n - 1}` with `n = 0` fails rather than wrapping. Greedy and possessive,
  as a literal bound.
- **References.** A parameter may be a reference, `names: &Names`, with its
  lifetime elided or named (`r<'x>(names: &'x Names)`), and the type need
  not be `Clone`: the reference is what is passed on. A rule's parser holds
  its arguments, so the parser borrows what they borrow. `&mut` is not
  supported: an argument is copied into each call of the rule.
- **Guards.** `if(m > n)` matches nothing and succeeds where the condition
  holds; otherwise it fails where it stands, as a backtrack, so the next
  alternative is tried. The message of the failure is the condition as
  written, or the one given: `if(c == Ctx::BlockIn, "a sequence entry")`.

A pattern of a computed bound is never one of the fixed-shape runs or scans
that a literal bound can be. `tests/yaml_indent_test.rs` is a subset of YAML's
block structure written the way its specification is.

### Generic Rules
Define reusable rules with generic types and parser parameters.

A rule can take **type** parameters (`<T>`) and **parser** parameters
(`(item)`). Parser parameters are substituted at each call site; the rule is a
template and is not compiled on its own. A type parameter is taken from the
call (`list<u32>(…)`) or, if omitted, inferred from the argument in the same
position (`list(item=u32)` gives `T = u32`).

```rust
# use winnow_grammar::grammar;
# fn main() {
#     grammar! {
#         grammar Test {
list<T>(item) -> Vec<T> = items:item* -> { items }
integers -> Vec<i32> = l:list(item=i32) -> { l }
explicit -> Vec<i32> = l:list<i32>(item=i32) -> { l }
#         }
#     }
# }
```

Declaring the parameter as `item: Rule<T>` ties its result type to `T`
explicitly; both spellings are equivalent.

The lifetime `'a` is taken: it is the input's, the one a rule's type names in
`&'a str`, so a rule cannot declare a lifetime parameter `'a` of its own. The
generated code's type parameters are named `__WgS`, `__WgEr` and `__WgB`, so
any other name - a rule's `<S>`, a user type `E` - is free.

### Left Recursion
Direct left recursion is automatically detected and compiled into an iterative loop, making expression parsing natural.

```rust
# use winnow_grammar::grammar;
# fn main() {
#     grammar! {
#         grammar Test {
 expr -> i32 =
    l:expr "+" r:term -> { l + r }
  | t:term            -> { t }

term -> i32 = i:i32 -> { i }
#         }
#     }
# }
```

### Shadowing Detection
The compiler rejects an alternative that can never match because an earlier
one always matches first: two identical alternatives, or an earlier one that
is a prefix of a later one (`"a" | "a" "b"`).

An action can fail by returning an error; the parser then backtracks and
tries the next alternative, just as when the pattern fails:

```rust,ignore
pub small -> &'a str =
    d:digit1 -> { if d.len() > 1 { return Err(/* backtrack */); } "one digit" }
  | _d:digit1 -> { "several digits" }
```

So an alternative whose action contains `return` or `?` is not checked: the
alternatives after it can still be reached.
