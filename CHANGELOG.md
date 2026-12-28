# Changelog


## [0.2.0] - Unreleased

### Added

- **`#[depth]` gives a rule's entries a limit on how deep the input nests
  (Nikaia #4794, ADR 32).** Beside every entry point of the rule stands one
  with the suffix `_depth` that takes the limit: `parse_<rule>_depth(500)`,
  `parse_<rule>_reader_each_depth(reader, &mut context, 500, reading, each)`.
  The rules that reach themselves count their levels against it, all rules of
  a cycle together; one level more is a parse error where it begins, which no
  alternative and no `recover(…)` goes on past. Before, such an input could
  only overflow the stack. An entry without a limit is compiled without the
  count, and a grammar without the attribute generates what it did.

- **`recover(rule, sync, |error, range| value)` makes a value of what failed
  (Nikaia #5074).** The optional third argument is called for each item that
  failed, with its `ParseError` and the range skipped, and the construct then
  yields `rule`'s own type instead of an `Option`. The error is there in
  every `Diagnose` mode: an item that failed in the fast pass, and only that,
  is parsed once more with the diagnosing engine, so its actions run twice.
  The error's offset is the whole input's and it carries its line, in a stream
  too. Without the third argument `recover` is generated as before. In the
  model, `Pattern::Recover` and `ModelPattern::Recover` have a new field
  `make`; `StepDrops` (hidden) has three more and is no longer `Copy`.

### Changed

- **`peek(p)` gives an alternative its first byte (Nikaia #4572).** The
  fast pass's first-byte guard passed over a lookahead: `peek("#C")` before
  an `until(…)`, whose first byte is anything, left the alternative without
  a set, and it was tried at every position. A `peek` matches only where its
  pattern does, so its byte is one the pattern begins with, whatever
  follows; where what follows is known, the byte is in both sets. `not(p)`
  still says nothing. A byte literal (`b"…"`, `b'x'`) has a first byte too,
  peeked or consumed; it had none before. No parse changes. Callgrind, Nikaia's VCF bench
  grammar over 56,649 records with its first alternative written
  `peek("#C") h:bytes(until(…))`: 42,108,895 to 41,429,054 instructions
  (12 a record), against 41,428,930 with `"#C"` consumed.

- **An action's refusal is the error (Nikaia #2624).** An action that ends
  the parse with `ErrMode::Cut` can build its error with the new
  `Diagnostics::refusal(input, e)`, or mark one it placed itself with
  `ParseError::decided()`: no failure recorded before it competes, however far
  it got, in memory and in a stream. With `external`, a guard that read one
  character past a matched list hid "the field `b` is missing". A refusal
  returned as a backtrack ranks like `external`, so it hides nothing the parse
  finds after it. `external`,
  and every parse, is as before. `ErrorCore` has a new field, `decided`.

- **A cut leaving the element of a repetition keeps its `item N` frame
  (Nikaia #2495).** Every repetition, in memory and in a stream, numbered an
  element's error with `item N` only when it backtracked; a cut inside the
  element (`"{" => digit+ "}"`) left the loop unnumbered, so the error could
  not say which element failed. It is numbered with the same index now and
  stays a cut. Only the failure path changes.

- **A character the end of a read cuts off is waited for.** A stream of a byte
  grammar (`input bytes;`) answered `invalid UTF-8` for text that is UTF-8
  where the bytes read so far ended inside a character, some way into a
  `text(until(…))` or a `raw_ident`. The step is now made again with more
  input. A character the whole input cuts off is still the error.
- **A cut inside `recover(rule, sync)` commits within `rule` (Nikaia
  #1216).** `stmt = "let" => n:NUM ";"` under `recover(stmt, ";")*` ended the
  whole parse at the first statement broken after its `let`; it is now
  skipped and recorded like one broken before it, with the error behind the
  cut. Past the cut no other alternative of `rule` is tried, as before. What
  ends the parse still: a byte that is not UTF-8, and an action that returns
  `ErrMode::Cut` itself. Only where a `recover` reaches both a cut and an
  action that may do that (it holds a `return`, a `?` or a macro that may hide
  one) does the generated code note which of the two it was (`rt::cut`
  instead of winnow's `cut_err`). In a grammar with a
  stream rule, `until(t; keep: n)` in a rule that `recover` reaches is
  refused also behind a cut, since the skip goes back over it.
- **`recover` fails as its rule did where the synchronization point never
  comes**, instead of with the end of the input its skip ran into.
- **`dec<T>(p)` reports why its text is no `T` (Nikaia #1216).** The reason
  (`number too large to fit in target type`) sits at the number's start and
  lost to `expected a digit` one character behind the number, which the run
  of digits had recorded on its way. That record no longer competes, and a
  refused number at the start of a repetition's item counts as an item that
  began, not as one that could have stood there.
- **A cut costs a grammar without a `#[stream]` rule nothing in the fast
  pass.** The books it keeps of the records a cut ruled out are empty there
  and nobody asks for them, so they are left to the diagnosing pass:
  `recover(stmt, ";")*` over statements with a cut takes 20 to 26
  instructions a statement less than before. In the diagnosing pass, an error
  that is only recorded is no longer copied.

- **An emitted value is held in the parse loop.** `Emitting::emit` and
  `Sink::push` are inlined into the rule that emits (`#[inline(always)]`):
  on Nikaia's VCF bench grammar with `until(...; max:)` on REF/ALT, LLVM
  had kept `push` out of line, and inlined it runs 453k instructions fewer
  in 56,649 records (49,225,314 to 48,771,823; callgrind). A second value
  of a step stays on `Vec::push`, whose growth is out of line already: a
  cold `push_more` for it cost 9 to 13 instructions a row where every row
  emits two (`examples/emit_profile.rs`, `two`, +1.4 % to +1.9 %), and
  gained nothing where it emits one. No parse changes.

- **An empty `WS` is skipped nowhere (Nikaia #4532).** A grammar whose
  `WS` is one alternative that matches nothing and does nothing
  (`WS = empty`, `rule WS = "" -> { }`) says it has no trivia, yet every
  two tokens still called `skip_trivia`, and in a stream its tracked copy
  with an edge. Skipping nothing leaves the input where it was and records
  no trivia a `_span` steps over, so the calls are now left out: between
  elements, before repetitions, folds, separators and delimiters, at a
  rule's start and end and in a stream's steps. No parse changes
  (`tests/empty_ws_test.rs`: each rule against its twin whose `WS` keeps
  every skip, value, consumption and rendered error alike). The action is
  read as Rust (`{ }`, `{ () }`), not as text; a labelled `WS` is not taken
  for empty. The README says how to write it, and names the rule `WS`
  where it said `ws`.
  Callgrind over 140.5 MB of the GIAB HG002 VCF (Nikaia's `@stream` VCF
  classifier): 158.0 to 152.2 million instructions, 791.0 to 761.0 a
  record.

- **A long stream item read in short reads is parsed again a logarithmic
  number of times (Nikaia #4538, ADR 27 §3).** A step that spans more than a
  block reads on until as much again as it spans has arrived before it is
  parsed again; it was parsed again after every read, and a pipe hands over
  64 KiB a read. 32 MiB in reads of 64 KiB: 25 parses where there were 516;
  a 57 MiB line through `cat file |`: 1.27 s to 0.066 s (0.055 s from the
  file). A step under a block is parsed again after each read, as before.
  `Reading::read_on` (new, on by default; `Reading::with_read_on(false)`)
  turns it off for a sender that sends a long item and then waits for an
  answer, which the stream would otherwise wait past.

- **A run of fields in a lexical rule is one scan (Nikaia #4532, ADR 24
  §12c).** `F "\t" F "\t" F "\t"`, with `F` an unbound `until` of two or
  three single bytes (or a plain rule that is only that), was a search, a
  literal and, in a stream, two edges per field. The fields of a run may be
  written differently - inline, through different rules, `line_ending` for
  `\n` - as long as they stop at the same bytes and end in the same
  separator. It is now one `rt::fields` /
  `rt::bytes::fields` call with the scan's static searcher
  (`FindBytes::fields`: 16 bytes a compare on x86-64, one search per field
  elsewhere) and one edge; a run the scan does not finish is parsed on as
  written from the field it stopped in, so it fails where and how it did.
  Fused in statement sequences, discarded sequence parsers and before the
  indexed match of a fixed-shape run. Callgrind over 140.5 MB of the GIAB
  HG002 VCF (Nikaia's `@stream` VCF classifier): 176.3 to 158.0 million
  instructions, 882.5 to 791.0 a record; simulated mispredictions 474k to
  616k.

- **A stream may count no lines: `ParseContext::positions` (Nikaia #4412,
  ADR-grammar-variants-v1).** `winnow_grammar::Positions` (`Lines`, the
  default, and `Offsets`) says what an error's position says; a context
  chooses it with `ParseContext::with_positions`. With `Offsets` every
  reader - `#[stream]` (`Buf`), held (`Pool`) and a `par_fold` rule's
  `parse_<rule>_reader` (`rt::fold_reader_as`, new; `fold_reader` keeps
  counting) - skips `count_lines` over the bytes it drops. The error's
  `Excerpt::line` is then 0, not known, and `ParseError::render_excerpt`
  renders it as `… at byte N, column C`, the line under it with a blank
  gutter, rather than print a line number it does not have
  (`render_excerpt_offsets` renders any excerpt so). In memory
  `ParseError::render_offsets(source)` renders the same; `render_as` and
  `render_excerpt_as` take the choice as a value. `Buf` asks for it only
  when it drops bytes: a stream that drops none opens with the instructions
  it took before. The match, the items and the failures are the same either
  way; only the message differs. On the GIAB HG002 VCF the line count was
  165 of a `@stream` grammar's 838 instructions a record.

- **A stream counts the lines it drops with memchr's vector count (Nikaia
  #4281).** `rt::reader::count_lines`, which every byte a stream drops
  passes through once (`Buf::drop_front`, the pool's parts), takes
  `memchr_iter(b'\n', ..).count()` from 1 KiB on, where memchr has a
  vector count (x86-64, aarch64, wasm32 with `simd128`): memchr's own count,
  AVX2 where the CPU has it. Shorter runs, and other targets, where memchr
  counts a byte at a time, keep the `u8` sums over runs of 255 bytes.
  Callgrind over 140.5 MB of the GIAB HG002 VCF (706-byte lines): 83.8 to
  32.9 million instructions; over 78.1 MB of 1BRC-like rows (15.6 bytes a
  line): 46.6 to 18.3 million; over 50 MB of two-byte lines: 29.8 to 11.7
  million. In time the gain is smaller - an AVX2 instruction does more
  than the SSE2 ones it replaces: about 10-15 % on runs of 4 KiB and more
  in cache, and next to nothing where memory bandwidth bounds the read.

- **An `_each` item parses unwrapped where nothing emits or shelves
  (Nikaia #3469).** Where no action below a stream rule emits (ADR 28) or
  shelves (ADR 30), the item step of `_reader_each` no longer parses inside
  `rt::stream::emitting`: no `Emitting` context, no sink taken from the
  spare, drained and given back, every item. The steps around the fold
  keep theirs; they run once a stream. Callgrind at opt-level 3 on
  Nikaia's scrubber, 1.04M items in 5.0 MB, output identical: the driver's
  own cost 176.6 to 101.1 million instructions, the total 587.9 to 515.0.

- **`bytes(until(t))` and `text(until(t))` are the scan, without a second
  cut (Nikaia #3550).** The skip of `until(t)` already yields what it
  consumed, but a capture wrapped it in winnow's `take`, which resets the
  input and cuts it again with a checked `split_at`: two bounds checks a
  call (`cmp; ja` and `sub; jb` to the panic) the scan's end, a hit or the
  input's length, never needs. A capture of a lone `until` with nothing
  bound inside is now that skip (`rt::text` of it where bytes become text).
  Nikaia's `examples/1brc.nika` (`bytes(until(";" | frame_end))`), 1,000,000
  rows, one thread, 1 codegen unit, callgrind, output identical: 149.48 to
  146.67 instructions a row, 21.59 to 19.60 conditional branches a row.

- **`dec<T>(digit{a,b})` with `b` at most 4 counts its optional digits
  without a branch (Nikaia #3548).** In a fixed run's indexed match, where
  `b` bytes are left, the required digits are tested as before and each
  optional one is taken in with a select (`cmov`/`adc`), only while the ones
  before it were digits; the per-digit tests stay for a field at the
  input's end. 1BRC's temperature `dec[i32](digit{1,2})` branched on its
  second digit, a mispredict a row in four. Callgrind `--branch-sim=yes`,
  Nikaia's `examples/1brc.nika` at 1 codegen unit, one thread, 1,000,000
  rows, output identical: 149.48 to 142.78 million instructions, 1,018,976
  to 755,026 conditional mispredicts (-6.7 Ir, -0.264 mispredicts a row).

- **A capture begins where its pattern does (Nikaia #3192).** The fast
  pass's first-byte guard (`first_bytes`) gave no set to `text(p)`,
  `bytes(p)`, `intern(p)` and `dec<T>(p)`, since a builtin called with
  arguments said nothing; an alternative beginning with one, or with a rule
  that does, was called at every position. Each consumes exactly what `p`
  consumes, from where `p` began, so its set is `p`'s (several patterns are
  a sequence; a cut inside still means no set). Nikaia's yaml package reads a tag as
  `s:text(TagForm)`, so its properties were tried before every key: on its
  10 MB bench input `Props` was called 551,589 times and is now called 733
  times, where a `!` or `&` stands. Callgrind, checks off, outputs
  identical: `yaml::events` large 2,314.3 to 2,245.1 million instructions,
  deep 62.84 to 60.20, scalars 93.24 to 93.08, small 0.634 to 0.624;
  `yaml::load` large 3,874.0 to 3,755.1, deep 87.29 to 84.84, scalars 95.95
  to 95.54, small 0.749 to 0.742.

- **A cut's cold pop no longer lets a fold's local input escape (Nikaia
  #3504).** `cut_end_pop` took `&mut ParseContext`, a pointer into the input
  that `on_local_copy` keeps on the stack for a fold's loop; the pointer let
  the copy escape, so the parse position stayed in memory and was written
  back after every token. It now gets the stash's buffer, `depth` and the
  length (the stash is cut to `depth` before the call, which then owns the
  entries above it) and the furthest error by value, and hands the merged
  error back; `cut_end` writes it back with `ptr::write`, without the
  out-of-line drop of what an assignment replaces. Results unchanged. (The
  stash moved out by value and written back, the first form of this
  change, cost `stream_cut` +2 an item in both builds: LLVM kept its
  address in a register on every `commit`'s fast path; passing `len - depth`
  instead of the length cost +2 / +1, a subtraction before the branch.)
  Callgrind, instructions per item against the previous main (default
  profile / one codegen unit): `esc_profile cut` -11 (-6.5 %) / -7
  (-4.2 %), `cut_profile stmts_cut` -1 / -1, `stream_cut` +1 / 0.

### Added

- **`until(t; max: n)` and `until(t; keep: n)` (Nikaia #4528, ADR 31).** A
  field's length in the grammar. `max:` is a condition: more than `n`
  bytes before `t` is no match, and the next alternative is tried. `keep:`
  always matches and yields the field's first `n` bytes; in a stream the
  rest of a field longer than the buffer is dropped as it arrives, so a
  line of 4 MiB reads through a `max_frame` of 4 KiB and the lines after
  it keep their offsets, spans, lines and columns in the whole input
  (`tests/until_keep_stream_test.rs`); the lines a dropped field held are
  counted. In a stream grammar no failure after a `keep:` may backtrack
  into the dropped bytes, or the grammar does not compile: the `until`
  needs a cut `=>` before it in its sequence or right after it, outside
  any `?`, `*`, `+` or alternative it could fail back to, and a rule that
  ends in one is called the same way - a backtrack would read the field
  without them.

- **A run that stops at an ASCII class is one word scan (Nikaia #3468).** A
  character loop whose only terminator is a class built-in - `(not(digit)
  any)*`, `(not(hex_digit) any)+`, `not(alpha1)`, and `until(digit)` - is
  scanned with `rt::class_not` (`AsciiClass::run_not`, the complement of
  `run`, eight bytes at a time) instead of three parser calls per character;
  `digit*`, `digit+`, `hex_digit*` and `hex_digit+` in a lexical rule are
  `rt::class`, as `digit0`/`digit1` already were, with the `expected a
  digit` of the first element kept. A class beside a literal, or two
  classes, stay a loop. Over bytes the scanned run is checked as text where
  `text(…)` makes it so, as for a literal terminator. Results unchanged;
  an IP scrubber's item step (`(not(digit) any)+ | digit+`) went from 323.6M
  to the figure in Nikaia #3468's report.

- **`parse_<rule>_reader_async`: a stream parsed inside a task, with no
  thread (Nikaia: async stream entry, #3431).** A stream rule marked
  `#[stream(async)]` (or `#[stream(each, async)]`) gets, beside its
  `parse_<rule>_reader`,
  `async fn parse_<rule>_reader_async(source: impl rt::AsyncRefill,
  context, reading, ..)`, and beside `_reader_each` an
  `async fn parse_<rule>_reader_each_async(.., each)`; a caller awaits it in
  its task (`G::parse_x_reader_async(conn, &mut ctx, reading).await`). Only
  the refill is awaited. `AsyncRefill` is one method,
  `read(&mut self, &mut [u8]) -> impl Future<Output = io::Result<usize>>`;
  no new dependency, any executor. The stream runs over a
  `rt::stream::Deferred` source: where the end probe cannot answer without
  a read, the step counts as touched and returns waiting; the entry rolls it
  back, awaits the refill and parses the step again, so the results and
  errors are the `&str` parse's at every cut of the input. A plain
  `#[stream]` generates no async entry and expands token for token as
  before; under `#[stream(async)]` the switch is the source's type
  (`Source::DEFER`, a constant): the blocking entries and the `&str`
  parsers keep their code and count exactly the
  instructions they did (callgrind, `--branch-sim=yes`, rows, long rows and
  an `each` document, whole and in 1460-byte chunks: remainder 0 after the
  start-up). The async entry costs about 100 instructions a read over the
  blocking reader in chunks (0.03 to 0.06 % on rows and documents, 1.9 % on
  8000-byte rows; 1350 a parse of a 185-byte message). Its future is `Send`
  where the source, the user state, the closure and its item buffer are: a
  task of a multi-threaded executor may await it. The deferring stream keeps
  a step it may parse again in a `Box<dyn Rerun + Send>`
  (`Source::Replayer`, `rt::stream::replayer_send`), the blocking stream in
  the `Box<dyn Rerun>` it had, so under `#[stream(async)]` the arguments of
  the rules on the stream's path and of its fold items must be `Send` (an
  `Rc` argument there does not compile); a plain `#[stream]` asks nothing
  of them.

- **`_state.shelve(text)`: items that view text an action made (ADR 30).**
  An action of a step of an `_each` entry keeps text of its own - a value
  with its escapes decoded - beside the input the step reads, and gets back
  a view with the input's lifetime: an item it emits or returns views that
  text as it views the input, several items the same text, with no copy.
  In `_reader_each_held` the text lies beside the pool buffer the step
  reads and goes with it, so a `Kept` or `Sent` item keeps it with the
  count it takes on the buffer anyway; in `_reader_each` it goes at the
  next read; in `_slice_each` and `_str_each` it lives for the parse. A
  text is never moved once kept. Every other parse - `parse_<rule>` in
  memory, whose items may outlive it, and the entries without `each` - and
  an action between two steps get the text back, `Err(text)`, where an emit
  goes nowhere too. `Act::shelve`, `ParseContext::shelve` and the trait
  `Shelves`; a rule whose action names `shelve` binds `_state` as `Act`,
  and the rules that reach it are bound `__WgC: Shelves<'a>`. A grammar
  that does not shelve generates the code it did. Callgrind (`examples/shelve_profile.rs`,
  ADR 30): 1375 instructions a row in `_reader_each` with the item a view
  of the shelved text, against 1391 with the item the decoded `String`;
  the existing profiles count the same, the held ones within 0.011 % (the
  store of each pool buffer, made once per buffer).

- **An emitted item views its input (ADR 28, revised).** The emit sink is
  typed by the items of `each` with their lifetimes: an action's
  `_state.emit(item)` may hand over an item that borrows the input
  (`&'a str`) - from a reader's buffer for the turn, or from the input in
  memory - with no copy and no count. In a grammar with a `#[stream(each)]`
  rule `_state` is a `winnow_grammar::Act` (a `Deref` to the
  `ParseContext`) and every rule an emit lies below is bound
  `__WgC: Emits<Item<'a>>`; each step of an `_each` entry parses with a sink
  of its own (`Emitting`) and hands it to `each` where the step is taken.
  An emit of another type no longer panics: it does not compile. The
  `TypeId`-checked `EmitSink` and the rewrite of the item type to `'static`
  are gone, and with them the driver's discards. An emit through the
  context itself during an `_each` parse panics (it would be lost). The
  sinks' room for a second value and more is reused from one attempt to the
  next (`Spare`): a step that emits two values allocates once per parse.
  A prefix or suffix step that ends the stream is parsed once: it asks the
  stream whether anything follows (`rt::stream::Probe`, one read into the
  free end of the buffer) instead of being parsed again after the read, so
  its actions do not run twice in any `Diagnose` mode. Callgrind, 200 000
  rows: a `_reader_each` 91.5 M -> 81.9 M Ir, one emitting per item 113.3 M
  -> 85.7 M, `_str_each` 69.4 M -> 69.2 M, a reader without `each`
  unchanged (2026-11-30, before the probe and the reused room).

- **`parse_<rule>_reader_each_held`: items kept past their turn (ADR 29).**
  `each` gets every item with a `rt::Hold` on the buffer it views;
  `hold.keep(item)` is a `rt::Kept<<rule>_item>` - the item and one count
  on that buffer, nothing copied - and `Kept::get` reads it for as long as
  it lives. `Kept::send` makes it a `rt::Sent<<rule>_item>`, `Send` where
  the item is, to go to another thread. The count is
  taken only for an item kept. The entry reads into a pool of buffers: the
  stream reads on into the free end of a held buffer, and when that is full
  goes on in another, copying only the step it had not finished; what it
  still needs of the earlier buffer it reads there. The items may hold
  `Reading::buffers` buffers the stream is done with (default 4); while
  they do, the parse waits for a `Sent` to be dropped on another thread.
  Where items `Kept` on the parsing thread hold every buffer that could
  come back, it fails with an error that says so instead of waiting for
  good. Every other entry
  reads into one buffer reused in place, as before. `<rule>_item` is the
  rule's item type as a family over its lifetime (`rt::HeldItem`); the
  item type must be covariant in it. Callgrind, 200 000 rows in blocks of
  4 KiB (`examples/held_profile.rs`, ADR 29): `_str_each` 480 instructions
  a row, `_reader_each` 532, `_reader_each_held` 531 with no item kept, 581
  with every item kept and dropped at once, 566 with the first kept for
  good, 619 with all kept; 0.0020 bytes copied per input byte against
  `_reader_each`'s 0.0078. A nightly Miri job in CI runs the pool's unsafe
  code.

- **`parse_<rule>_str` and `parse_<rule>_str_each`: the slice entries over a
  `&str`.** In a text grammar the input of a `&str` is known to be UTF-8, so
  the stream does not check it again (`Stream::whole(.., checked, ..)`); both
  entries call one function with the slice entries. `examples/str_profile.rs`
  against `slice_profile`, default build: `slice` 40.0M against 41.0M,
  `list` (20 000 short inputs) 75.3M against 87.1M.

- **`parse_<rule>_slice` and `parse_<rule>_slice_each`: a `#[stream]` rule
  over an input that is all in memory.** The stream reads the slice where it
  is (`Stream::whole`, nothing copied), so every step has the rest of the
  input (`Pass::last`), and the generated steps then run step functions made
  from the plain rules (`…_plain`) instead of the edge-tracked copy: noting
  where the window ends can change nothing there. The reader's prefix,
  suffix and end steps call them too, but not its fold's item: the plain item
  rule would get a second caller there, and the fold in memory would no
  longer take it in (`cut_profile stmts_*`, a call per item).
  In a grammar with a `#[stream]` rule the plain copy moves its spans by
  `ParseContext::origin` too (0 in memory), so positions agree. The passes
  are the parse in memory's (ADR 17, `rt::stream::slice_passes`): a stream
  with nothing diagnosed and, only if that fails, one with every step
  diagnosed - on the user state from before the first under `Replay`, on the
  one it left under `ReplayInPlace`; `each` sees no item twice. So a
  successful slice keeps no step for a diagnosis, and a cut that stays open
  across a fold costs it no second pass. Errors and the user state are the
  parse in memory's (`stream_slice_test`, and `stream_diagnose_test`,
  `cut_error_wins_test`, `stream_step_records_test` under every mode).
  The stream picks its source when it is compiled (`Stream`'s `WHOLE`), so
  the reader pays no test for it. callgrind, `examples/slice_profile.rs`, one
  codegen unit: `slice` 41.2M
  against `memory` 39.8M; `doc_cut` (a cut open across 200 000 items)
  445.2M against `doc_none` 428.0M.

- **`collect L;`: the collection a grammar's repetitions collect into.** A
  grammar that declares it collects every bound repetition (`xs:x*`, `xs:x+`,
  `xs:x{n,m}`, `xs:recover(r, s)*`) into `L<T>` instead of `Vec<T>`. `L` is a
  path naming a type with one type parameter; `L<T>` implements the new trait
  `winnow_grammar::Collect<T>` (`empty`, `push`, `len`; implemented for `Vec`
  and `VecDeque`). New in `rt`: `repeat_collecting_bounded::<C, …>`, the loop
  `repeat_recording_bounded` now is at `C = Vec<O>`. A grammar that declares
  nothing generates the call it did, and the delegation compiles away:
  callgrind counts the same instructions before and after for 200 000
  collected elements (386 125 212 both). SYNTAX.md, *Collections*.

- **Any visibility on a rule.** A rule takes `pub(crate)`, `pub(super)` or
  `pub(in path)` as well as `pub`, and every function generated for it
  (`parse_r`, `parse_r_reader`, `parse_r_reader_each`) gets it, so a crate
  can keep a grammar's entry points out of its public API. The model's
  `Rule::is_pub: bool` is now `Rule::vis: syn::Visibility`. SYNTAX.md,
  *Rules*; `tests/visibility_test.rs`, `tests/ui/visibility.rs`.

- **`fold(rule, init, step, sep = p, min = n, max = m)`.** A fold takes a
  separator between two items and bounds on the number of items, in memory,
  in place and under `#[stream]` / `#[stream(each)]`. The separator is taken
  only with the item after it, so a trailing one is left in the input; with
  fewer than `min` items the fold fails with the next item's error, and a
  stream that ends short gives the same error at the same offset (new:
  `rt::fold_bounded`, `rt::fold_in_place_bounded`, `rt::no_sep`,
  `Stream::short`; the closure of `Stream::items` takes the item's number
  as a third argument). `max = 0`, `min > max`, a repeated or
  unknown argument and any of them on `par_fold` are refused where they are
  written. SYNTAX.md, *fold*.

  A fold that uses none of them costs what it did before (callgrind,
  `scripts/profile-stream.sh` and `scripts/profile-cut.sh`, identical
  instructions per row and per statement): the plain fold keeps its own
  loop, and the item functions of a streamed fold take the separator flag
  only when there is a separator.

- **Computed fold bounds: `fold(..., min = expr, max = expr)`.** `min` and
  `max` take an expression of any integer type as well as a literal, as the
  bounds of `x{lo, hi}` do (ADR 26 D3): over a value bound before the fold or
  a rule parameter, evaluated once where the parser reaches it, and read as a
  repetition bound is (a bound below zero is below every count). Where no
  count fits - a computed `max` below zero or below the `min` - the fold fails
  where it stands (in memory a backtrack, under `#[stream]` the fold's short
  error, with the same offset and message); a computed `max = 0` takes no
  item. Works in memory, in place and under `#[stream]`. The model's
  `Pattern::Fold` and `ModelPattern::Fold` gain `computed:
  Option<Box<FoldBounds>>`. `tests/fold_computed_bounds_test.rs`.

- **Rule parameters of reference type.** A rule takes a lent value -
  `names: &Names`, `a: &A, b: &B`, `n: &'x T` - and passes it on to the
  rules it calls; the value need not be `Clone`. The generated parser
  captures the reference's lifetime, elided or named. SYNTAX.md, *Values:
  arguments, bounds and guards*; `tests/ref_param_test.rs`.

- **Minimum Rust version 1.88**, declared as `rust-version` in all three
  crates. `winnow-grammar-macros` is on edition 2024: the generated parser
  captures the lifetimes of a rule's reference parameters by the 2024 rules,
  whatever the user's edition. The other two crates stay on 2021.

- **`_state.emit(value)`: values from any action reach a stream's `each`**
  (ADR 28). An action anywhere in a `parse_<rule>_reader_each` - the stream
  rule's, one on its path, the item's or a rule nested in the item - hands a
  value of the item type to `each`, in order with the items, once: values of
  attempts the stream driver throws away (refills, diagnosing passes,
  replays) are dropped. `Break` on an emitted value ends the parse as on an
  item. Everywhere else `emit` returns `false` and drops the value; a value
  of another type panics with both type names. New: `ParseContext::emit`,
  the hidden field `ParseContext::emits` and type `EmitSink` (a struct
  literal of `ParseContext` needs `..Default::default()`). Only
  `#[stream(each)]` rules generate different code. A `#[stream]` reader
  without `each` does no emit work per item: `cut_profile` `stream_*` -0.09 %,
  `stream_profile` `stream` +0.39 % (one instruction per row, a code-layout
  shift in the item loop that removing the emit code entirely makes larger,
  not smaller; measured with rustc 1.98.0, LLVM 22.1.8, valgrind 3.26,
  codegen-units 16; `docs/performance.md`). SYNTAX.md, *Values from any action:
  `emit`*; `tests/stream_emit_test.rs`.

- **Measurements say what they were measured with.** `scripts/perf-env.sh`
  prints the rustc and LLVM version, valgrind and the release profile;
  `compare-perf.sh`, `profile-cut.sh` and `profile-stream.sh` print it above
  their tables. `docs/performance.md`, *What a count depends on*: numbers in
  pull requests, ADRs and this file carry that line.

- **`compare-perf.sh` builds each revision twice**: with the release
  profile as it is (what users get) and with `codegen-units = 1` (what the
  change itself does, free of where the compiler splits the crate). A case
  fails only if it is slower in both; slower in one only is reported as a
  shift in the code layout, a warning. On ADR 28 (rustc 1.98.0, LLVM 22.1.8):
  the merged change passes with `stream_profile stream` at +0.39 % / +0.0006 %,
  its first version, a discard per item, fails at +14.4 % / +6.0 %.
  `docs/performance.md`, *Two builds*.

- **The pool's unsafe code is checked three ways in CI** (ADR 29 *Checks*):
  Miri runs the tests of `rt::pool` and now of `rt::reader` (`Shelved`, new
  unit tests) under Tree Borrows as well as Stacked Borrows; a `loom` model
  of the pool (`--cfg loom`, its `Arc`, atomics, `Mutex` and `Condvar` from
  `loom` through `src/rt/sync.rs`, its bytes and texts marked with `loom`
  cells) runs every
  interleaving of a parsing thread and threads that drop sent items, up to
  three preemptions; ThreadSanitizer runs the held and shelve tests over a
  std built with it. Miri and ThreadSanitizer run on a pinned nightly. A
  build without `--cfg loom` compiles to what it did.

### Breaking Changes

- **A stream keeps at most 256 bytes of a line for an error's excerpt**,
  not the whole line up to `max_frame`. A line that began further back is
  dropped like any other byte: on input without a newline `_reader_each`
  no longer holds everything it read and moves it at every growth (1.50 ->
  0.006 bytes moved per input byte, `held_profile each_flat` 548 -> 538
  instructions a row). The excerpt of an error on such a line starts at
  the oldest byte still kept, counts its column in bytes, and says so in
  the new field `Excerpt::truncated`; `render_excerpt` shows it with a
  leading `…`. A struct literal of `Excerpt` names the new field.

- **`Reading` is `#[non_exhaustive]`**: a struct literal of it no longer
  compiles. It is made with `Reading::new(block, max_frame)` or
  `Reading::default()`, and `with_buffers`, or its fields are set on one;
  a field added later breaks no caller. It gains the field `buffers`, read
  by `_reader_each_held` alone.

- **A stream lends its context to a step; the rules of a grammar with a
  `#[stream]` rule are generic over the context type.** A reader or slice
  entry moved the 256-byte `ParseContext` into each step's input and back -
  a prefix, a suffix, the end, every attempt - and cloned it at the start and
  wrote it back at the end. Now each step that runs once borrows it
  (`&mut ParseContext`, `rt::stream::Step`); the item loop still holds it,
  moved in and back once a window (`rt::stream::Held`): lent, LLVM loads the
  pointer again after every item (26 instructions an item, measured). So the
  rules of such a grammar take `C: winnow_grammar::Ctx` - `ParseContext<S>`
  in memory, `&mut ParseContext<S>` in a step - instead of the user state
  `S`, and read `ParseInputOf<'a, C>` / `ParseBytesOf<'a, C>`
  (`ParseInput<'a, S>` is `ParseInputOf<'a, ParseContext<S>>`). What changes
  for a user: an `extern rule` that such a grammar calls takes the context
  type, `fn r<'a, C: Ctx>(i: &mut ParseInputOf<'a, C>)`, and reaches the
  context with `i.state.cx()` / `cx_mut()` (SYNTAX.md, *Hand-written parsers
  in a stream grammar*); a rule named with a turbofish names the context,
  `parse_x::<ParseContext<()>>()`. Grammars without a `#[stream]` rule are
  unchanged. With it, the loop over a window that holds the rest of the
  input - every window of a slice - is compiled apart (no touch to check,
  nothing to put back), and `rt::skip_trivia` is always inlined: rustc had
  stopped taking it into the item rules once its type parameters changed.
  callgrind against main, default build / one codegen unit:
  `stream_profile list` (20 000 short streams) -10.3 % / -17.9 %,
  `slice_profile list` -9.4 % / -23.2 %, `stream` -0.8 % / -0.8 %,
  `cut_profile stream_none` -2.2 % / -5.5 %, `slice_profile doc_none`
  -2.4 % / -6.1 %; in memory `cut_profile stmts_none` +0.05 % / -8.2 %.
  One case is slower in both builds, `slice_profile memory` (+0.5 % /
  +2.5 %): the same rule as `stream_profile memory`, which is faster
  (-0.01 % / -1.7 %) - the register allocation of one function in that
  binary, five instructions a row.

### Performance

- **A stream checks the end of its window only where a parse can still
  fail.** In a grammar with a `#[stream]` rule every parser was wrapped in
  `rt::edge`, which notes a success near the end of the window too. A rule
  that cannot fail after its last byte matched (no action or fold closure
  in it that may return an error, not a template, not on the stream's path)
  is now *covered*: inside it every wrapper notes only failures, and the
  call from outside it is checked in full (ADR 27 §3, *Covered rules*).
  What `peek`, `not`, `recover`, `until`'s fallback terminator and a
  built-in with arguments match is still checked in full. Nikaia's VCF
  grammar bench, 200 000 records: 152.2M -> 141.3M instructions, the same
  output. `tests/stream_test.rs`.

- **A field of 16 to 31 bytes ends before the AVX2 search.** Where the
  inline SSE2 head of `FindBytes2` / `FindBytes3` finds nothing in the
  first 16 bytes, the far search compares the next 16 with SSE2 as well,
  and starts the AVX2 searcher after the bytes already read. A new
  `find_profile` scans `until(";" | "\n")` over names that end in each of
  the three. Callgrind, instructions per row against the previous main
  (default profile / one codegen unit): 24-byte name -12 (-6.1 %) / -12
  (-6.1 %), 40-byte name -4 (-1.6 %) / -4 (-1.6 %), 9-byte name ±0.

- **Fewer registers held in a fold's loop: the whitespace word scan out of
  line, the trivia memo keyed on addresses, the cut stash grown without a
  drop.** Three places where LLVM kept or lost a value it did not need to:
  `AsciiClass::run` answers a run of one byte with a second byte test and
  leaves the eight-byte scan to `run_words`, out of line, whose five
  64-bit constants were otherwise hoisted into callee-saved registers and
  pushed the fold's position and length onto the stack; `skip_trivia`
  keys `ParseContext::trivia_memo` on the address of what is left rather
  than its offset, which saves the load of the input's start and a
  subtraction per skip; `commit` writes the grown stash back with
  `ptr::write` instead of an assignment, whose drop of the empty vector,
  out of line, made the input escape. Callgrind, instructions per item
  against the previous main (default profile / one codegen unit):
  `cut_profile stmts_cut` -51 (-2.7 %) / -228 (-11.0 %), `grouped_cut`
  -93 (-4.6 %) / -154 (-7.3 %), `stream_cut` -103 (-4.9 %) / -158
  (-7.3 %), `slice_profile doc_cut` -107 (-5.3 %) / -165 (-7.7 %), `list`
  -52 (-12.9 %) / -9.8 (-2.7 %). A new `esc_profile` measures a fold whose item
  has a cut against the same fold without one (Nikaia #3504).

- **A parse's sink room is kept for the next parse on the thread (Nikaia
  #3339).** Each generated stream entry (`each`, held, reader, async) made
  a fresh `Spare`, so a program that parses many documents grew its event
  sink from nothing in every parse: 724 `grow_one` calls for the 308 files
  of the yaml test suite. The entries now start from `Spare::kept()`, the
  room the last parse on the thread put back (a parse inside another
  leaves the larger room, a room of another item size is not handed out).
  The first parse on a thread keeps nothing, so a program that parses once
  registers no thread destructor, and a room of more than
  `Spare::KEEP_MAX` (64 KiB) is freed at the end of its parse, so one large
  document does not hold its room on the thread until the thread ends;
  growing afresh tells only in small parses. Nikaia's yaml `events` over the suite:
  6,347,860 to 6,186,210 instructions checks off (-2.5 %), 7,411,314 to
  7,244,169 on; a single-document input costs about 30 instructions more
  per process.

- **`commit` keeps the cut stash in registers.** `commit` pushed onto the
  cut stash with `Vec::push`, whose grow path takes `&mut Vec`; the
  stash's address escaped, and its length, capacity and pointer were
  reloaded from memory around every commit in a hot loop. The grow is now
  a cold function that takes the vector by value, and the fast path
  writes the slot and sets the length. Behaviour is unchanged. A `fold`
  or `par_fold` over a row with a cut: -1 instruction a row in both
  builds. 1BRC
  (instructions a row, 1 codegen unit): opt 169.7 -> 163.9, safe
  173.7 -> 165.8. `compare-perf.sh` (16 codegen units / 1): `cut_profile`
  stream_cut -0.047 % / -0.046 %, `fixed_profile` tenths 0 / -0.09 %,
  `slice_profile` doc_cut -0.048 % / 0; `cut_profile` stmts_cut and
  grouped_cut are slower at 16 units only (+0.32 % / +0.05 %, a register
  shift in the row loop). Every `slice_profile` case, `none` included,
  reads about +4 740 in both builds: `none` parses nothing, and the
  difference is in glibc's start-up (`vfscanf`, `strtoul` reading the
  process maps), not in the parser - the instrument, not the change.
  Measured with rustc 1.97.0 (2d8144b78, LLVM 22.1.6), valgrind-3.22.0;
  release profile: codegen-units 16 (default), lto false (default).

- **A fold loop keeps the parse position in registers.** The input reaches
  a fold behind a pointer that the parse's cold paths (error constructors,
  `record`) hand on, so LLVM took it as escaping, kept the input in memory
  and wrote the position back after every token. Every fold loop - plain
  and in place, bounded or not, and so every `fold` and `par_fold` - now
  runs on a local copy of the input (`rt::on_local_copy`) and moves it back
  once when the loop ends. If the loop unwinds, only the state is moved
  back; the input keeps the position from before the fold (`Slice` is
  `&str` or `&[u8]`, so that slice is still valid). `compare-perf.sh`
  (16 codegen units / 1): `stream_profile` plain -14.6 % / -14.6 %,
  frames_memory -14.5 % / -13.9 %, frames_reader -12.5 % / -12.0 %;
  `span_profile` plain -17.5 % / -2.3 %; `cut_profile` stmts_cut -4.8 % /
  -0.1 %; no case slower in both builds. An in-place `par_fold` over a
  1BRC row with or without a cut: 20 to 27 instructions a row fewer in
  both builds.

- **A fixed-width run reads its first bytes as an array (ADR 24 §8e).** A
  run of §8's elements tested the length before every byte it read
  (`b.get(at)`), seven times a row on 1BRC's line. A run whose elements
  match at most 64 bytes together is now generated twice: where that many
  bytes are left it matches over a `&[u8; W]` (`first_chunk`), so LLVM
  drops every per-byte length test, and the advance inside that copy no
  longer tests the byte before the cut; where fewer are left it matches
  over the slice, as before. A wider run, or one with an element of no
  widest match, is generated once. Nothing observable changes; the run's
  code is there twice. Nikaia's 1BRC (`examples/1brc.nika`, callgrind,
  1 000 000 rows, one thread): 180.1 -> 172.9 instructions a row
  optimized, 183.1 -> 175.9 safe at 16 codegen units, 175.0 -> 168.9 and
  180.9 -> 172.2 at one. New compare-perf case `examples/fixed_profile.rs`
  (`tenths`, `dates`); every other example builds to the identical binary.

- **A fold whose item always consumes leaves out the zero-progress guard.**
  Every fold kept the position before each item and compared it after one,
  so that an item matching the empty input could not spin it for ever. The
  macro crate now proves, conservatively, which items cannot match empty
  (`analysis::consuming_rules`, a least fixpoint, and `always_consumes`):
  a non-empty literal, a delimited group, a sequence with one such element,
  a group whose every alternative is one, `+`, a fixed repetition with a
  minimum above 0, and a call of a rule of the same grammar with that
  proof. Built-ins, rules named by a path, `until`, `peek`, `not`, a cut, a
  guard, `recover`, `count`, `?`, `*`, a computed bound and a parameter of
  the rule (which shadows a rule of the same name) all count as maybe
  empty, and a fold over them keeps its guard as before. The `rt::fold_*`
  entries take the answer as a new argument `may_be_empty` after `min`;
  where it is `false` the loop neither reads nor compares the position, and
  the failure paths, once per fold, read it from the checkpoint. Nikaia's
  1BRC (`examples/1brc.nika`, callgrind, 1 000 000 rows): 199.9 -> 192.1
  instructions a row optimized, 202.9 -> 195.0 safe; `compare-perf.sh`:
  the stream and slice fold cases 4.0 to 4.6 % fewer, no case more in both
  builds.

- **`cut_end` drops the scope's `None` without a call.** The usual end of
  a cut scope - one entry past `depth`, the scope's own `None` - is now
  tested as `len - 1 == depth`, so only `depth` stays live across the
  scope, and the `None` is dropped by shortening the length (`set_len`)
  instead of `pop`, which called the drop of what it took; `truncate`
  costs 4 to 24 instructions an item more than either. Every other case
  goes to the cold `cut_end_pop` as before. Behaviour is unchanged.
  `compare-perf.sh` (instructions an item, 16 codegen units / 1):
  `cut_profile` stmts_cut -3 / -4, grouped_cut -4 / -3, stream_cut
  -1 / -13, `slice_profile` doc_cut -0.6 / -14; a `fold` or `par_fold`
  over a row with a cut -2 a row in both builds. (`commit` growing its
  stash cold, in the form proposed with it - the stash moved out and grown
  through `&mut` - cost 2 to 7 an item, in both builds for a fold over a
  row with a cut, +2 / +2, and `stream_cut`, +4 / +4, and was left out;
  the cold grow by value came later, see *`commit` keeps the cut stash in
  registers*.)

- **`cut_end` inlines only the length test and the scope's own `None`.**
  The end of every cut scope ran a pop loop inlined into the rule, and LLVM
  computed an element's address above the loop's test even where nothing
  was set aside. Now only the usual case - exactly one entry past the
  scope's depth, the scope's own `None` - is popped inline; every other
  (an error set aside in the diagnosing pass, a sequence with more than one
  cut of its own) goes to a `#[cold] #[inline(never)]` `cut_end_pop`, one
  call more for those. Behaviour is unchanged. Nikaia's 1BRC
  (`examples/1brc.nika`, callgrind, 1 000 000 rows): 199.89 M -> 197.27 M
  instructions optimized (-2.6 a row), 202.87 M -> 200.25 M safe;
  `compare-perf.sh` cut_profile: no case slower in either build.

- **A stream parse zeroes only the room it hands the next read.** A
  `std::io::Read` may only be handed initialised bytes, so the reader's
  buffer (`Buf`, the blocking, held and `AsyncRefill` paths alike) and each
  pool buffer zeroed a whole block - 1 MiB by default - before the first
  read: a message of 185 bytes paid for 1 MiB of `memset`, 98 % of its
  parse. The room handed is now 4 KiB at first and sixteen times what has
  been read after that, up to the block, so a parse of `n` bytes zeroes
  `O(n)`; a pool buffer keeps how much of it is initialised and zeroes past
  that only as the room grows, and `Buf` allocates the block at once and
  zeroes it piece by piece, so the room grows in place. Output is
  unchanged. Callgrind, 10 000 messages of 185 bytes in chunks of 1460:
  10 670 M -> 225 M instructions (-97.9 %), 10 683 M -> 238 M through
  `AsyncRefill`; large inputs, net of start-up: 5.8 MB of rows whole
  -0.27 %, in chunks -0.15 %, 6 MB of long lines whole -6.4 %, the `&str`
  parse unchanged (Nikaia: a stream parse zeroes a 1 MiB buffer before
  reading, #3456).

- **Off x86-64 the scan for two or three bytes is inline again.** The
  out-of-line `find_far` that keeps the SSE2 head small is out of line on
  x86-64 only; elsewhere there is no head, and the extra call in front of
  `memchr2` / `memchr3` cost Nikaia's 1BRC 2 % of its instructions on
  aarch64 (perf stat, instructions:u).

- **A scan for two or three single bytes searches its first 16 bytes
  inline.** `until(";" | "\n")` and its kin (`rt::FindBytes2`,
  `FindBytes3`) called memchr's AVX2 searcher for every scan: a call LLVM
  cannot inline (compiled for a CPU feature the caller is not), behind a
  check of its `OnceLock`, with a `vzeroupper` on the way out - most of
  the cost of a field of a dozen bytes. On x86-64 the first 16 bytes are
  now compared inline with SSE2, which every x86-64 has, against the bytes
  the `static` keeps sixteen times over; only a field that does not end
  there goes on to the AVX2 searcher, out of line. Nikaia's 1BRC
  (`until(";" | frame_end)` over the station names, callgrind, 1 000 000
  rows): 212.4 -> 202.9 instructions a row at 16 codegen units and
  215.9 -> 200.0 at one in its safe build, 209.4 -> 199.9 and
  213.9 -> 193.8 optimized.

- **The first-byte guard sees through values, parameters and `empty`.** An
  alternative that began with a call with arguments, a call of a rule with
  parameters, or `empty` / a rule that consumes nothing (Nikaia's `here`,
  `rule __nikaia_here = empty @ at`) had no first-byte set and was always
  entered. A call's values are now left out - a typed parameter reaches a
  guard, a computed bound, an action or a further call's values (ADR 26
  D2), none of which changes where the rule begins - and the rule's set is
  its own patterns'; a bound computed from a value still counts as one that
  may be 0. `empty` is passed over like a lookahead, a rule that may match
  nothing is a nullable element instead of an unknown one, and a syntactic
  rule called in a lexical one begins with the grammar's own `WS` (with
  `WS = ""`, at its own first token). Templates and calls with type
  arguments still get no set. callgrind against main: `param_profile yaml`
  -0.26 % / -0.47 % (one codegen unit), every other case the identical
  binary; Nikaia's YAML events bench, large input, 3,303.8 M → 2,962.2 M
  instructions (-10.3 %), 6.0 M fewer rule calls.

- **The fast pass calls a rule's body, not the body wrapped in its label.**
  A rule's inner function ran its body through `.context(Label)` in both
  passes, though the fast pass collects no label. Since the rules of a
  stream grammar became generic over the context (`Ctx`), LLVM merged the
  return of a body that failed with the one that succeeded: a rule that
  did not apply wrote its whole result, a `Node` of 120 bytes in yaml,
  where it had written the error's three words - sixteen stores for every
  alternative tried and dropped. The fast pass now calls the body
  directly; the label wraps it where errors are recorded, and under
  `trace`. callgrind against main, default build / one codegen unit:
  `param_profile yaml` +0.08 % / -2.7 %, `span_profile plain` -3.3 % / 0,
  `slice_profile memory` -2.0 % / -2.5 %, `cut_profile stmts_none`
  -1.1 % / -0.3 %; no case is slower in both builds, seven in one
  (`slice_profile list` +1.5 % / -0.2 % the largest). A new profile,
  `alt_profile`, measures exactly this - alternatives that fail at their
  first byte, in rules that yield 120 bytes - and catches the regression in
  both builds: `dual` -7.8 % / -2.7 %, `plain` -1.1 % / -1.0 %. Nikaia's yaml, with
  its own build (lto, one unit): load 5,174 M -> 4,986 M Ir on its large
  input, 143.8 M -> 139.6 M on its deep one, events -4.7 % / -3.5 %, the
  typed facade -4.1 %, nothing slower.

- **A stream parses on the caller's context, not a clone of it.**
  `Stream::new` cloned the context and its `Drop` wrote the clone back - Vec
  and Arc clones, a drop of the old context and three copies of 256 bytes a
  parse. The stream now borrows the caller's context for its length; steps
  that run once are lent it, and the item loop reads it out once a window
  and writes it back (`rt::stream::Hold`), also as a panic unwinds through
  the loop, so the caller's context is never left moved-from
  (`tests/stream_panic_test.rs`). callgrind against main, default build /
  one codegen unit: `stream_profile list` -10.1 % / -9.1 %, `slice_profile
  list` -11.8 % / -11.9 %; nothing slower in both builds. Reusing one
  context for many short parses saves another ~10 % there (two allocations
  and their frees a `ParseContext::default()`).
- **Fewer allocations for a short input.** An interner's map and its stash
  of lookup tables share one `Arc` (one allocation and free a
  `ParseContext::default()` instead of two); the reader's buffer does not
  grow for the read after a short one, which most likely finds the end; and
  the items a fold's end may have to parse again keep the last two inline
  (`Replay::Ended`). callgrind against the previous main, default build /
  one codegen unit: `stream_profile list` -14.5 % / -15.0 %,
  `slice_profile list` -5.1 % / -6.1 %, `str_profile list` -5.3 % / -5.2 %;
  nothing slower in both builds. What remains a short stream allocates:
  the context's `Arc`, the reader's buffer and the stream's `pending`.
- **`examples/span_profile.rs`**: in a grammar with a `#[stream]` rule a span
  bound with `@` adds the context's `origin` - one instruction a span,
  +0.48 % / +0.38 % on 200 000 spans (#43).

### Fixed

- **A cut failure in a stream's item is where it is.** Where one window held
  several items, the diagnosing pass over the window (`Diagnose::Eager`, and
  every `parse_<rule>_slice`) moved a cut failure by the start of its item on
  top of its place in the window: `ab;ab;ab;ac;` was refused at offset 19, now
  at 10, as in memory (`tests/cut_error_wins_test.rs`).

- **A `b"…"` literal cut by the end of a stream's window reads on.** The
  stream's lookahead counted a byte-string literal as one byte, so where
  nothing longer looked ahead, a window that held `ab` of `b"abcdef"` took
  the failure as final: `b"abcdef" | "x"` read `xabcdefx` in memory and
  failed in a stream at every read size. It is counted at its length
  (`tests/stream_test.rs`).

- **`WINNOW_GRAMMAR_EDGES=1` builds every grammar again.** A grammar with a
  `#[stream]` rule did not compile in that mode (`__WgS` not found: the one
  tracked copy lost the context parameter its stream steps take), so
  `scripts/test-edges.sh` failed on 24 test targets. Fixed, and CI runs it.

- **`test_case!` compiles in a crate without a dependency on `paste`.** Its
  expansion wrote `use paste::paste;`, resolved in the user's crate; it now
  names the re-export `winnow_grammar::paste` (hidden). Cargo's "unused
  dependency `paste`" warning goes with it.

- **The UI tests match the toolchain in use.** CI is pinned to Rust 1.100.1
  (was 1.98.0), the current stable, and `tests/ui/{emit,reader,state}.stderr`
  hold its wording; on 1.100.1 they failed over rustc's notes alone, not over
  any message of the macro's.

- **A stream item that ends where the input read so far ends is taken
  before the next read (Nikaia #3436).** `rt::edge` noted a parser that
  succeeded within `k` bytes of the window's end as touching it, so an item
  whose last part is a literal (`"[" w:until("]") "]" ";"`) and that ended
  exactly at the end of a read was thrown away and parsed again after the
  next read returned: a line-at-a-time `_reader_each` caller saw each item
  one read late. A literal, or a group or a rule of the grammar whose every
  alternative ends with one, looks at nothing past where it stops, so the
  generator now wraps it in `rt::edge_exact` (`rt::edge_reach_exact`),
  which notes only a failure where it began within `k` bytes of the end.
  An item that ends with a parser that could take more (`i64`, a run)
  still waits for the read. `tests/stream_item_at_end_test.rs`.

- **A choice whose value nobody reads may have alternatives of different
  shapes (#59).** `("," | ":" not("x"))? "a"` failed to build with E0271:
  the alternatives yield `&str` and `(&str, ())`, and `alt` needs one
  output type. A discarded group already voided each alternative; now every
  place that never reads what it matched generates its pattern as
  discarded: an unbound `?`, `peek(..)` and `paren`/`[..]`/`brace(..)`,
  `not(..)`, the terminator of `until(..)`, `count(..)`, the
  synchronization point of `recover(..)`, and the sequence of an unread
  group (as in `("q" ("," | ":" not("x"))?)*`). A labelled element in such
  a sequence keeps its value for the guard that reads it. Found by Nikaia.

- **A call of a rule followed by a cut no longer ends the rule (#58).**
  `rule Item = "a" -> { 1 } | sep => "b" -> { 2 }` failed to build with
  "expected ident": the lookahead that detects the next rule (an identifier
  and then `=`) also matched `sep =>`, since `=` matches the first
  character of `=>`. It now leaves `=>` out. Found by Nikaia.

- **`_reader_each_held` no longer fails while a buffer is on its way home
  (ADR 29 §4, #56).** The pool decided whether to wait or fail by looking
  for a buffer that can come back; one whose last item another thread had
  just dropped no longer upgraded and was missed, so the parse failed
  although the buffer arrived a moment later. It now counts: it fails only
  where every buffer besides the stream's is held by a `Kept`. Found by the
  Loom model of the pool.

- **Shadowing check rejected valid grammars.** If an action returns an
  error, the parser backtracks and tries the next alternative, but the check
  reported that alternative as dead code ("Alternative 1 and 2 are
  identical"). It now skips an alternative whose action contains `return` or
  `?`.

- **An emit is a push, not a box.** The sink of `parse_<rule>_reader_each` /
  `_slice_each` held each emitted item as a `Box<dyn Any + Send>` and
  downcast it again for `each`; it now holds a `Vec` of the item type behind
  one box, so an emit costs no allocation. `EmitSink::drain::<T>()` hands out
  the items themselves; `set_aside` returns a `Kept`. Found by Nikaia #2435
  (`EmitSink::push` 14.9M for 50,412 events of a yaml stream).

- **A stream step at the end of the input is parsed once.** A prefix or
  suffix whose fast attempt touched the end of its window was rolled back and
  parsed again after the next read, even when that read found the end of the
  stream and the window was unchanged; with a zero-sized state that read
  comes only then, so the last step of every stream was parsed twice (a yaml
  stream whose prefix holds its only document: the whole document). The read
  now comes first, and when it brings nothing the attempt stands.
  `tests/stream_step_records_test.rs`, *a step that ends the stream is parsed
  once*.

- **A stream diagnoses only on failure again (ADR 17).** A prefix or suffix
  step that matched was parsed again by the diagnosing pass at once
  (`record_chunk`), and so was the item before the end of every fold: a
  successful stream paid for a diagnosis it never read, about as much as the
  diagnosing pass of the whole step. These replays are now kept as pending
  (`rt::stream::Replayer`, which the generated reader hands over when the
  stream asks) and run only when a failure comes, a cut sets aside what was
  recorded, or never, once the stream is past where their failures reached.
  Messages are unchanged (the stream and diagnostics tests pass as they
  were). callgrind, `examples/stream_profile.rs list`: 499 480 809 → 178 669
  164 instructions. `Stream::chunk`, `items` and `finish` take the replayer
  factory as a new last argument, and `rules` as `&'static`.

- **`_state` in the actions of a `#[stream]` rule's reader functions.** The
  binding was spanned `mixed_site`, so an action's own tokens could not name
  it; it is spanned at the call site now, as in memory (ADR 28).

- **A rule's own lifetime parameters.** `r<'x, T>(…)` put `'x` after the
  generated type parameters (`__WgS`, `__WgEr`), which Rust rejects; the
  rule's lifetimes now come right after `'a`. `tests/ref_param_test.rs`.

- **A guard reads a label of its own repeated group** (ADR 26 D4). In
  `(k:digit "=" v:digit if(k <= v))+` or `(x:any if(p(x, flow)))+` the guard
  saw no label bound before it in the group - the group was a tuple of
  parsers, all built before any ran, and rustc said "cannot find value".
  Such a group now runs as statements that bind each label and yield the
  same tuple. Only a group with a guard after a label takes this path; every
  other group generates the code it did, and the binaries of all profile
  examples are identical before and after. `tests/values_test.rs`.

- **Generated code names the standard library by full path.** The annotation
  on a bound repetition (`let xs: Vec<_>`), the `Ok(…)` that wraps an action,
  the `Ok`/`Err` of left recursion and the `std::fmt::Debug` bound on the
  state parameter were written unqualified, so a crate with its own `Vec`,
  `Ok` or `std` in scope (`use super::*` brings it into the grammar's module)
  broke the expansion. They are `::std::vec::Vec`,
  `::core::result::Result::Ok`, `::std::fmt::Debug`; `#[with_span]`'s span
  field is `::core::ops::Range<usize>`. `tests/collect_test.rs` expands
  grammars where `Vec`, `String`, `Option`, `Result`, `Box`, `Some`, `None`,
  `Ok` and `Err` are the crate's own.

## [0.1.0] - Unreleased

### Parallelism

- **A `par_fold` rule reads from a `Read`** (ADR 27 §1):
  `parse_<rule>_reader(reader, &context, how, reading)` and
  `parse_<rule>_reader_with(…)` read the input in blocks, cut each just past
  the last frame boundary in it, parse what lies before the cut as
  `_pieces` does and merge in order - the answer of the parse in memory, in a
  buffer of at most `reading.max_frame` plus one block. A text grammar's
  bytes are checked as UTF-8 per block; errors are at their offset in the
  stream. Generated only where the rule's type does not borrow the input.
  New in `rt`: `Reading`, `fold_reader`, `text_block`.

- **`#[stream]`: a fold read from a `Read` one item at a time** (ADR 27 §3).
  A rule marked `#[stream]` that reaches a `fold(ITEM, …)` through rules of one
  alternative gets `parse_<rule>_reader(reader, &mut context, reading, …)`:
  the parse of the whole input in memory - value, or the same error at the
  same offset - in a buffer of about `max_frame` past each item. For YAML's
  documents, one large JSON array, an XML root's children: formats whose
  items no byte search finds. A grammar with such a rule wraps every parser
  in `rt::edge`, which notes when a parse touched the end of its input, and
  gives up the indexed runs of ADR 24 §8 (+14 % instructions in memory); a
  grammar without one generates what it did. `rt::touch` is for a
  hand-written parser that looks further ahead, `rt::span_at` for a position
  it takes itself; SYNTAX.md, *Reading from a stream*, says when.

- **`#[stream(each)]`: the caller sees every item** (ADR 27 §3).
  `parse_<rule>_reader_each(…, each: impl FnMut(&Item) -> ControlFlow<B>)`
  shows each item of the fold once, in order, before the fold's step takes it;
  `Break(b)` ends the parse there and returns `Ok(Break(b))` without reading
  further. Generated only for rules that ask. SYNTAX.md has an iterator on top
  of it (a thread and a bounded channel) and `recover` in a stream's item.

- **A stream diagnoses with items further back**: an item whose abandoned
  attempt or lookahead recorded a failure past the items after it is replayed
  too, so the error is the parse in memory's here as well. Only grammars that
  can record such a failure (an option, repetition or alternative whose
  attempt reads more than a token) track it, with `rt::edge_reach`; rows and
  lists pay nothing. Under `Diagnose::Eager`, an item retried with more input
  no longer keeps what it recorded over the partial input.

- **Errors of a stream carry their line**: `ParseError::excerpt` and
  `render_excerpt()`, which renders as `render(source)` does in memory.

- **Items are numbered across pieces.** An error in a later piece of
  `parse_<rule>_pieces` said `in item 3` for the third item *of its piece*;
  it now counts the items before the piece. `rt::fold_pieces_counted` returns
  the count.

- **`par_fold` pieces are claimed while the work runs** (Nikaia ADR-372 D4,
  D5, D8): `Parallelism::Claimed { piece, order }` cuts the input near every
  `piece` bytes, each piece repairing its start to just past the first
  boundary at or after it, and makes each piece a rayon job of its own, so a
  worker that is done takes the next and a slow core holds back only its
  piece. `rt::Order::Kept` merges the results in input order;
  `rt::Order::Any` merges them into one result per worker as pieces end, for
  a merge that also commutes. `Pieces(n)` and `Auto` run their pieces the
  same way. Every piece is parsed; when several fail, the first one's error
  is returned, under either order. A piece left empty by a frame longer than
  it is not parsed. The pieces run on rayon's current pool, so a caller
  bounds the workers with `ThreadPool::install`; the merge now has to be
  `Sync`.

### Performance

- **A run takes in a small rule of fixed shape it calls** (ADR 24 §8d): where
  a lexical sequence calls a rule whose whole body is one run of fixed-shape
  elements (one alternative, no call of its own, no parameters or span, an
  action without `return`, `?` or a macro), the rule's elements stand in the
  call's place in the caller's run and its action runs on what they bound. A
  `=>` between two elements and a `frame_end` resolved to a literal now join a
  run too, so 1BRC's `";" => TENTHS frame_end` is one run. The called rule
  keeps its own parser; a mismatch and the diagnosing pass call it as
  written, so an error inside it names it, at the same offset with the same
  message. Nikaia's `examples/1brc.nika`, callgrind over 1 M rows: 239.3 →
  232.1 instructions and 1.08 → 1.06 mispredictions per row.

- **Cuts at a known boundary are not checked** (ADR 24 §12a): `rt::rest`,
  `lit_byte`, `digit`, the cut at a scan's hit, `advance` after an indexed
  run and the text of a one-byte literal it binds cut the input without the
  character-boundary check where UTF-8 makes it one - just before or after an
  ASCII byte, or at the end. The `unsafe` is in one helper per input kind with
  a `debug_assert!`; every function the generated code calls stays safe for
  any argument, so `#![forbid(unsafe_code)]` crates still compile. Over bytes
  the same helpers drop the bounds check. Nikaia's `examples/1brc.nika`,
  callgrind over 1 M rows: 273.4 → 266.9 instructions per row.

- **A scan for two or three single bytes keeps its searcher** (ADR 24 §12b):
  `until(";" | "\n")` and its kin are `rt::scan_to_bytes` with a `static`
  `rt::FindBytes2` / `FindBytes3` per scan site, memchr's AVX2 searcher built
  on first use; without AVX2 or off x86-64, `memchr2` / `memchr3`. New direct
  dependency `memchr` (already in the tree through winnow). 266.9 → 245.4.

- **A bounded `dec<T>` is read in the indexed run** (ADR 24 §8c, supersedes
  §8b's rejection): `dec<T>(digit{m,n})` joins a run of fixed-shape elements
  when `n` digits always fit in `T`, its value accumulated digit by digit;
  one-byte literals in a run are compared as bytes and an optional one is
  taken without a branch. Mismatches and the diagnosing pass run the elements
  as written, so errors are unchanged. 245.4 → 239.4 instructions and
  1.58 → 1.08 mispredictions per row.

- **Fewer cuts of the text, and the rest seen to be safe** (ADR 24 §12, #23):
  an unbound element of an indexed run is not sliced; `until(a | b)` without
  `line_ending` no longer cuts twice to look back for a `\r`; the cut at a
  scan's hit follows a compare of the hit's byte, which lets LLVM remove the
  character-boundary check. No `unsafe`. Nikaia's `examples/1brc.nika`,
  callgrind over 1 M rows: 337.1 → 319.1 instructions per row.
  `tests/scan_cut_test.rs` holds the scans to the position-by-position path.

- **A fold's step may change the accumulator in place** (ADR 24 §11, #22):
  a step whose first parameter is written `&mut` - `|acc: &mut Acc, item| …`,
  or `&mut _` - is run as `rt::fold_in_place_recording` /
  `rt::par_fold_in_place_recording` and never moves the accumulator, where a
  step that hands it back copies it in and out per item. One loop serves both
  forms; `tests/fold_in_place_test.rs` holds them to each other on every
  string up to six characters. Nikaia's `examples/1brc.nika`, callgrind over
  1 M rows: 344.1 → 337.1 instructions per row.

- **A one-byte literal is compared as a byte in the fast pass** (ADR 24 §8a):
  `";"`, `','` and a `frame_end` whose boundary is one byte are
  `rt::lit_byte`, one compare and one `next_token`, where winnow's `literal`
  looped over the pair and cut with a boundary check. The diagnosing pass is
  unchanged, so are the messages (`tests/lit_byte_test.rs`). Nikaia's
  `examples/1brc.nika`, callgrind over 1 M rows: 438 → 418 instructions per
  row; with the temperature read as `dec<i32>(digit{1,2})`, 417 → 390.

- **`dec<T>` over a fixed run, measured and left as it is** (ADR 24 §8b):
  accumulating the value inside the indexed match came out even with
  `rt::dec` once mispredictions are counted, and is not in. New tests hold
  `dec` to the element-by-element parse, its overflow error included.

- **A run of fixed-shape elements in a lexical rule is matched by index**
  (ADR 24 §8). `"-"? digit{1,2} "." digit` was four parser calls, one of
  them a repetition with a checkpoint per digit; in the fast pass it is now a
  few byte comparisons and one advance. A failed match, and the diagnosing
  pass throughout, run the elements as before, so errors are unchanged
  (`tests/fixed_run_test.rs` checks both spellings on every string up to six
  characters). Nikaia's `examples/1brc.nika`, callgrind over 1 M rows:
  676 → 608 instructions per row (−10 %), mispredicts 4.56 → 4.21 per row;
  on the clock, one core, no difference outside noise.

  **Measured and not kept**: one `memchr_iter` per input handing each frame
  its end, instead of a `memchr2` per frame - 706 per row and +17 % time,
  because a fifteen-byte line was searched twice instead of once. The
  backward walk to the separator that a hand-tuned 1BRC loop uses would
  accept `a;b;1.0` where `until(";" | frame_end)` rejects it, and measured
  649 anyway. ADR 24 §9.

### Documentation

- **ADR 16 is withdrawn; ADR 24 carries frames forward** with what had
  drifted brought up to date - a `par_fold` rule skips nothing anywhere, and
  its driver is `parse_<rule>_pieces(input, &context, how)` plus
  `parse_<rule>_pieces_with` - and adds Part II, what a bounded format buys
  the parser.

- **A cached name up to sixteen bytes is not looked up again to be checked.**
  The intern cache keyed a slot by the first eight bytes and verified every
  longer hit with `resolve` - which in `ThreadedRodeo` is not an index but a
  `DashMap` lookup by symbol, a hash and a shard lock. A slot now holds the
  first and the last eight bytes, which together with the length *are* any
  text of up to sixteen; only longer ones are verified. The slot grows from
  16 to 24 bytes (512 slots: 8 → 12 KiB). Callgrind, net of input
  construction, 200 000 lookups:

  | | instructions | D1 misses | mispredicts |
  | :--- | ---: | ---: | ---: |
  | 40 identifiers, `ctx.intern` | −47.7 % | +0.2 % | −20.7 % |
  | 413 station names, `ctx.intern` | −24.1 % | −11.7 % | −3.4 % |
  | the same identifiers through a parse | −16.5 % | +0.3 % | −19.1 % |
  | the same stations, `intern(until(";"))` | −10.5 % | −4.7 % | −12.0 % |

  Wall clock in `benches/interning.rs`: `parse/rows` −20 %, in eight pieces
  −12 %, `parse/idents` −3 %.

  **Measured downstream, that alone lost**: Nikaia's compiler went 67.06 M →
  67.40 M instructions (+0.5 %). It builds ~870 short-lived contexts per
  compile, and each paid for a fresh table - now 12 KiB instead of 8, every
  slot written empty - while its short names never reached the check this
  saves. The benchmarks above use one long-lived context and could not see it.

- **A context's lookup table is handed on to the next context on the same
  interner.** A dropped context returns its table to its `InternerContext`,
  which keeps a few; the next context on that interner takes one instead of
  allocating, and finds it warm - the symbols are that interner's, so they are
  still right. A table never reaches another interner. One lock per context
  lifetime, nothing on the lookup path. Callgrind, 870 contexts of 40 lookups
  each on one interner (Nikaia's shape): **12.67 M → 4.78 M instructions
  (−62 %)**, mispredicts 96 k → 51 k; one long-lived context is unchanged.

- **`digit` tests a byte instead of decoding a character.** It was winnow's
  `one_of('0'..='9')`, which decodes UTF-8 and then tests the range; a digit is
  one byte. Callgrind, per parse: `digit` 79 → 66 instructions, `digit{1,2}`
  96 → 67, the 1BRC temperature `-12.3` 209 → 157, `digit*` 15 → 9 per
  character. Branches fall with the instructions (the temperature 3.78 M →
  3.18 M over 100 000 parses) and mispredicts are flat, so this removes work
  rather than trading it. Wall clock in `benches/repetition.rs` agrees: the
  200 000-digit run −39 %, `tenths` −14 %, `digit{1,2}` −26 %. Nothing
  observable changes: the value, the position and the error are the same.

- **A whitespace skip already made is not made again.** A PEG tries one
  alternative after another, and each begins with the implicit skip at the
  same position: Nikaia's grammar made 148 000 skips for 7 KB of source.
  `skip_trivia` now remembers the last skip that succeeded - which skip, where
  it began, where it ended - and a skip from either end of it costs a
  comparison. Measured under callgrind on Nikaia compiling `1brc.nika` (7 KB):
  the parse **21.1 M → 15.2 M instructions (−28 %)**, the whole compiler run
  97.7 M → 79.5 M. The memo is reset at the start of every parse and of every
  diagnosing pass, whose user state `Diagnose::Replay` may have put back; a
  trivia rule's actions already have to write the same thing however often
  they run, since backtracking runs them again and again.

- **An alternative that cannot begin with the next byte is not tried in the
  fast pass.** The generator works out the bytes each of a rule's
  alternatives can begin with (`winnow_grammar_model::first_bytes`) and puts a
  one-bit test in front of it. Sound or nothing: an alternative that can match
  nothing, begins with `any`, a hand-written parser, a rule with parameters, a
  cycle or a cut gets no test. The diagnosing pass tries every alternative as
  before, so `expected one of: …` is unchanged. On Nikaia a name was checked
  against some thirty keywords a call at a time; now it is thirty bit tests.

- **A hand-written parser need not build an error nobody reads.**
  `ParseError::from_input(i)` is the full error in the diagnosing pass and,
  in the fast pass, one without content - no allocation, no next word, and
  `add_expected`/`with_message`/`with_priority` on it are free. The generated
  call of an `extern rule` sets `ParseContext::diagnosing` for it. Nikaia's
  number literal, tried at every operand and usually failing, built 2 070
  errors to drop them for 7 KB of source.

- **`until(a | b)` no longer allocates per call.** The needles were copied
  into a list with `\n` appended each time; on short lines that cost more
  than the scan.

  These three together, after the skip memo, on the same measurement: the
  parse **15.2 M → 12.4 M instructions**, the whole run 79.5 M → 73.8 M -
  `1brc.nika` **21.1 M → 12.4 M (−41 %)** in all.

- **A character loop is a scan.** `(not("\"") not("\\") any)*` - the usual
  string body - and every loop of that shape is generated as `until("\"" |
  "\\")`'s `memchr` scan instead of a parser call per lookahead and
  character. On 216 KB without a terminator: **4.4 µs against 560**, the same
  as `until`; on a twelve-character string 35 ns against 39, so the fixed cost
  of the scan does not cost the short case anything (`benches/repetition.rs`,
  `char_loop`). It applies to an element of one or more `not(t)` followed by
  the built-in `any`, in a lexical rule, where every `t` is a terminator
  `until` can scan for and the loop's value is not bound; `SYNTAX.md` has the
  conditions. Nothing observable changes: the text, where the loop stops,
  `+`'s failure and the message at the end of the input are the same
  (`tests/char_loop_scan_test.rs`).

- **A rule with several alternatives skips its leading whitespace once, not once
  per alternative.** `−19.8 %` of a whole compiler run, measured under callgrind
  on Nikaia parsing 2000 functions (300 KB):

  | | before | after | Δ |
  | :--- | ---: | ---: | ---: |
  | instructions | 1,025,494,823 | 822,239,436 | **−19.8 %** |
  | branches | 129,633,498 | 104,035,212 | **−19.8 %** |
  | mispredicts | 2,771,029 | 2,513,896 | **−9.5 %** |
  | D1 misses | 1,144,537 | 1,149,150 | +0.4 % |
  | LL misses | 351,771 | 352,265 | +0.1 % |

  Every column that should move moves and the cache columns are flat, which is
  what a change that removes *work* looks like - as opposed to one that buys a
  mispredict with instructions (§2 of the findings that closed TODO §5).

  **The mechanism.** A syntactic rule skips whitespace where it starts. That
  skip was emitted *inside* each alternative, so a sixteen-way rule ran sixteen
  skips at the same position to consume one blank, and every one of them but
  the winner was thrown away. A rule with a `# "…"` label already hoisted it -
  for an unrelated reason, so that the label's offsets line up - and that is
  where the effect was first seen: adding a label to one Nikaia rule was worth
  8.8 % on its own. Hoisting it for every multi-alternative rule is the general
  form.

  Nothing observable changes. Nikaia's 26-row error corpus - which exists to
  catch a message that moved - is byte-identical, and its 183 tests and this
  repository's 296 pass unchanged.

### Breaking Changes

- **winnow 1.0.** The generated parsers and `rt` are built on winnow 1.0
  instead of 0.7; a crate that names winnow types beside a grammar (its own
  `extern rule` parsers, a `ParseInput` it builds) moves to 1.0 with it.
  winnow 1.0 implements `alt` for at most nine parsers and `Parser` for
  tuples of at most eleven, where 0.7 went to twenty-one; the generator nests
  a wider choice, nine at a time and in the order written, and runs a longer
  sequence in a closure that yields the same flat tuple, so a grammar of any
  width compiles as before - and no longer stops at twenty-one alternatives
  (`tests/wide_test.rs`).
- **The integer built-ins are `rt::dec_uint` and `rt::dec_int`**, no longer
  winnow's `dec_uint` and `dec_int`, which since winnow 1.0 check as UTF-8
  the ASCII digits they matched: on the 1BRC shape with `t:i32`
  (`benches/interning.rs`, `parse/rows`) that made a parse about 30 % slower.
  What is accepted, what is consumed, where a failure is and how it renders
  are winnow's, on every string of up to four characters over text and over
  bytes (`tests/dec_builtin_test.rs`). One thing differs: a value too large
  for its type says so ("number too large to fit in target type") where it
  reported only the position.

- **`ahash` is a default feature**, and `ahash-compile-time-rng` is new. The
  interner's hasher was std's `RandomState` unless asked; Nikaia measured
  `ahash` at **2.5-3.6 % of a whole compile** (1brc 55.66 M → 54.23 M
  instructions, n-body 62.91 M → 60.55 M, k-nucleotide 57.17 M → 55.56 M),
  from names it looks up after the parse, where the lookup cache does not
  reach. Breaking for one kind of user: `ahash` seeds from `getrandom`, which
  does not compile for `wasm32-unknown-unknown` unless the application picks a
  backend. **Migration**: either pick `getrandom`'s `wasm_js` backend in the
  application, or depend with `default-features = false, features =
  ["ahash-compile-time-rng"]` - the same hasher seeded at build time, which
  builds for wasm32 as it is. README's *Cargo features* says what each costs.
  CI now builds both WebAssembly configurations, so the promise is checked.

- **A repetition of a character class yields the text it matched**, not its
  elements: `digit{1,2}`, `digit*`, `digit+` and `any{n}` are now `&'a str`
  instead of `Vec<char>`. `{n,m}` is borrowed from regular expressions, where
  `\d{1,2}` matches text and not a list of characters, and the `Vec` was a copy
  of input the parser had already walked over - no grammar in this repository
  wanted it, all of them turned it straight back into a string, a count or a
  number. `digit*` is now the `digit0` the built-in table never had, and
  `digit+` the `digit1` it has.

  The classes are `digit` and `any` - they consume one character and yield it
  unchanged. `char` is **not** one although it yields a `char`: it parses a
  character *literal*, so `'\n'` is four characters of input and one of value,
  and its text is not its value. A repetition of a rule still yields its
  elements, because those are values the parser built.

  **Migration**: `d.iter().collect::<String>()` becomes `d.to_string()`,
  `for c in d` becomes `for b in d.bytes()`, `d[0]` becomes an index into the
  slice or a `d.chars()`. `d.len()` keeps working and still counts the digits.
  In a syntactic (lowercase) rule the text now includes the whitespace between
  the elements, since that is what was consumed - a numeric run belongs in a
  lexical rule, as it already did.

  It is also the last allocation on the 1BRC path: `TENTHS` measures 60 ns ->
  29 ns (`benches/repetition.rs`, one machine), which is below the same rule
  written by hand.

- **`parse_<rule>_pieces` takes a context, not a factory** (ADR 19 §2). Every
  piece parses with a clone of it, so the interner inside is shared and symbols
  from two pieces mean the same thing. That was possible before and nothing did
  it: the factory made the safe answer the one you had to know to write, and
  every call site in the tests and the documentation passed
  `ParseContext::default`, giving each piece an interner of its own — two
  different words could share an id, one word could have two, and nothing
  failed.
  - **Migration**: `parse_X_pieces(input, ParseContext::<()>::default, how)`
    becomes `parse_X_pieces(input, &ParseContext::<()>::default(), how)`.
  - A `user_state` that must start empty in every piece — a slot table whose
    numbers are the piece's own, an accumulator that must not be copied — uses
    the new **`parse_<rule>_pieces_with`**, which keeps the closure. For that
    workload it is the ordinary entry point; the surprising answer is now the
    one you have to name.
  - Unchanged: `rt::fold_pieces` still takes a factory, being the layer a
    caller with its own executor uses.

- **`until(…)` returns the text it skipped** (`&'a str`) instead of `()`. Binding
  it (`s:until(";")`) was possible before but gave the unit value, so there was
  nothing a grammar could do with it; scanning produces the slice anyway, and
  discarding it would have cost an extra combinator to hand back something
  useless. Unbound uses are unaffected.
  - **Migration**: a binding that relied on the unit type stops compiling; drop
    the binding, or use the slice.

- **Own diagnostics engine.** `parse_<rule>()` returns `winnow_grammar::ParseError`
  instead of `winnow::error::ContextError`. The message text changes: `invalid X`
  becomes ``expected one of: `&`, identifier; found unexpected token `)` `` plus
  the rule stack (`in ty`, `in arg`, `in item 1`). Selection by progress, then
  priority, then aggregation — the contract is `docs/adr/adr15-diagnostics.md`,
  one test per point in `tests/diagnostics.rs`.
  - **Migration**: code that checks message text adjusts it. Hand-written
    parsers plugged into a grammar return `ErrMode<ParseError>`; `ParseError`
    implements `ParserError`, `AddContext<StrContext>` and `FromExternalError`,
    so winnow combinators keep working unchanged.
- **`ParseContext`** has two new fields, `furthest` and `rules`. Code that
  builds it through `Default` is unaffected.

- **Lazy diagnostics** (`docs/adr/adr17-lazy-diagnostics.md`). Every entry
  point first parses with a zero-sized error type and only diagnoses a
  failure, by parsing again with the engine above; on a `par_fold` rule from
  the item the fast pass stopped in. Messages are unchanged. What changes:
  - `ParseContext` has two more fields, `diagnose: Diagnose` (`Replay`,
    `ReplayInPlace`, `Off`, `Eager`; default `Replay`) and `fold`;
    `ErrorCore` has `undiagnosed`. `Default` users are unaffected.
  - An action that mutates `user_state` is replayed after a failure - on a
    clone-restored state under `Replay`. See the ADR's side-effect contract.
  - `rt::fold_pieces` takes the rule's two instantiations (`EmptyError`,
    `ParseError`) instead of one parser; `rt::RtError` is now the bound the
    generated code puts on its error type parameter, and the runtime helpers
    are generic over it. Rules cannot name a generic parameter `E`.
  - **Migration**: none for a grammar; a caller that wants the old behaviour
    sets `ctx.diagnose = Diagnose::Eager`.

### Fixed

- **A user type named `S`, `E` or `B` is no longer hidden by the generated
  code.** The generated functions named their state and error type
  parameters `S` and `E`, and the callback's break value of
  `parse_<rule>_reader_each` `B`; a user type of that name in a rule's type
  or action meant the parameter instead - `struct S { a: i64 }` with
  `top -> S = …` was rustc's "expected struct, found type parameter `S`".
  They are now `__WgS`, `__WgEr` and `__WgB`, and a generic rule may name its
  own parameter `S` or `E`. `tests/type_param_hygiene_test.rs`.

- **A lowercase `par_fold` rule skips no whitespace either.** Its entry point
  already skipped none, so that pieces and the whole input agree; but a
  syntactic rule still skipped at its own start and before every item of the
  fold. In one go a frame lost its leading blank and a blank line between
  frames passed; in pieces a frame at a cut lost it as well, and which frames
  those were depended on the chunk count - the one thing `par_fold` promises
  it does not. A `par_fold` rule is now generated as lexical whatever its
  name, which is what its body - the fold, and nothing else - already asks.
  `a_syntactic_par_fold_rule_skips_nothing_between_frames` checks one go
  against 1 to 8 pieces on the inputs that used to differ.

  Found downstream by Nikaia's 1BRC example, which wrote `pub rule file`: a
  station ` Hamburg` came out as `Hamburg` at one setting and ` Hamburg` at
  the other. The skip that found nothing on every other line was 71 of its
  658 instructions a row (callgrind, 1 000 000 rows, 413 stations); without
  it, 587.

- **What fails inside a `peek(…)` or `not(…)` is no longer an expectation.** A
  lookahead consumes nothing and demands nothing: an alternative whose
  lookahead says no simply does not apply, so its failure is a test that said
  no rather than something the grammar wanted there. Recorded, it put the
  *test* in the message and won on progress, because a lookahead is tried one
  token further along than the thing that actually belongs.

  Found by the grammar that needs the idiom: `peek(("{" digit))` is how a
  repetition bound is told apart from a brace group, and every brace group
  that was not a bound then reported `expected a digit`. Nikaia's `n:digit1
  { n }` - an action block missing its `->` - now reports ``expected `->` ``.
  The error is still returned, so the alternative fails as it did; only the
  recording is suppressed, inside the lookahead and on the error that comes
  back out of it.

- **A losing alternative took its error with it.** `alt` keeps the first
  alternative that matches and throws away what the ones before it found.
  Usually right - they failed where they started and said nothing the `alt`
  does not know. Where a *shorter* alternative succeeds over one that read
  tokens first, it is how the useful message disappears: `{ a` against
  `stmt = name "(" ")" | name "{" "}" | name` parses `a` as a bare name, and
  nothing is then known about the position after it. An alternative that had
  **begun** is now recorded, the same treatment `x?` and `x*` already get; one
  that failed where it started still is not, or every branch not taken would
  be in the message.

  Measured on Nikaia's corpus, where three rows had been filed as "the
  whitespace skip wins on progress" and were this instead: `let xs = [1, 2`
  reported ``expected one of: `//`, whitespace`` because `let` and `xs` each
  parse as an expression statement and the alternative that would have said
  `expected expression` at the `[` was abandoned. All three now say
  `expected expression`. So does an unterminated string literal, which reports
  the `"` it is missing rather than `` `\`, any character ``.

- **Two requirements at one position are told apart by how long each has been
  open.** The one whose attempt started earlier is the structure the reader is
  inside; the other is a guess made a token ago. Without it, `fn f() {` … at
  end of input reported ``expected one of: `(`, `{` `` - an identifier that
  could have been a call or a struct literal - over the `}` an unclosed block
  is missing, because two expectations beat one on priority. That is the flaw
  the ranking removed for optional continuations, and it applies again as soon
  as both sides are requirements. `ParseError::begun_at` carries it and the
  comparison sits above priority.

- **An element that *began* is not an optional continuation.** A repetition at
  or above its minimum records the element's error instead of returning it, and
  `record` marked the whole of it optional - including what the element had
  already established. Where the entry rule is a repetition (`program = item*`)
  that is everything, so an unfinished item's missing `}` ranked no higher than
  the operators a complete expression could have continued with, and lost to
  them on priority.

  The distinction is whether the attempt got anywhere: an error at the position
  the element was tried at is the ordinary "something else could have gone
  here"; one further along belongs to an element that read tokens and did not
  finish, and what it was missing is a requirement. `fn(){let 1;` at end of
  input now reads ``expected `}` `` with `let` in the note, where it used to
  report every continuation of the statement before it.

  The check is against the end of the trivia the element skipped, not against
  its start - a rule skips whitespace before its first element, so an attempt
  that failed one blank along has consumed nothing of its own. Skips chain (a
  rule skips at its start, then the first element of its sequence skips again
  at the same position), so `ParseContext` carries the chain's span and
  `rt::skip_trivia` extends it; it is written only when the error type records
  at all, so the fast pass does not pay for it.

- **`text(p)` and `dec<T>(p)` could not appear inside a `#[frame]`.** The
  frame check had no arm for either in `builtin_may_consume`, so `_ => true`
  said they consume anything and the walk rejected the grammar the check
  exists for:

  ```text
  error: the built-in `dec` in rule `TENTHS` can consume the boundary "\n" of
  frame `MEASUREMENT`
  ```

  `intern(p)` was already excepted, with the reasoning that fits all three:
  each is a map over its argument - `text` a `.take()` over the run, `dec` a
  `try_map` over the same text - and consumes exactly what the argument
  consumes, which the `RuleCall` arm checks on its own. Transparent, not
  opaque: `text(any{3})` in a line-framed rule is still rejected, and the
  message now points at the `any` (`tests/ui/frames.rs`). Found by Nikaia's
  1BRC example, which had to be written `#[frame(…, unchecked)]` to measure at
  all.

- **An expectation was discarded for having fewer alternatives than the one
  beside it.** `merge` promoted an error carrying two or more expectations to
  `PRIO_AGGREGATED` and, at equal offset, *returned that side and dropped the
  other*. `WS = (WSE | COMMENT)*` - the documented way to support comments -
  has two, so every syntax error in such a grammar read ``expected one of:
  `//`, whitespace`` and the token that would fix the input was gone. It is
  not about comments and not about whitespace: `xs:item* "."` over `1 2 x`
  reported ``expected one of: `#`, integer literal`` and dropped the `.`, with
  no custom `WS` anywhere. Any rule with two or more alternatives suppressed
  every single-expectation error at its position.

  Ranking is by **what the grammar required**, on two axes, and nothing is
  discarded by either - what loses becomes a `note: also possible here: …`
  line under the message.

  - A **requirement** outranks an **optional continuation**. The runtime
    already drew that line: `repeat_recording_bounded` *returns* the element's
    error below the minimum and merely *records* it at or above, and
    `opt_recording` only ever records - so `ParseContext::record` is by
    construction the optional path and marks what it stores. A repetition
    below its minimum still returns, so nothing here suppresses a repetition's
    reason for stopping, which is often the useful half.
  - Among optional continuations, the **implicit whitespace skip** ranks last.
    The first axis cannot separate it: where the entry rule is a repetition
    (`program = item*`) everything is optional. Codegen calls the skip through
    the new `rt::skip_trivia`, so only what the generator inserts is marked -
    no rule names, no declaration, and a `WS` a grammar calls itself stays an
    ordinary rule.

  Whitespace alone is left out of the note, and that is the criterion the rest
  follows from: the skip is greedy, so at this offset it has already taken
  everything there was and supplying more only moves the same failure to
  offset + n. "Expected whitespace" asks for an edit that cannot work. A
  comment form stays, because a `/` where `//` belongs is a real mistake.

  `ParseError` gains `also`, `optional` and `trivia`; `also_possible()` is the
  note's contents. `tests/expectation_ranking_test.rs` covers all three cases.
  Found by Nikaia, whose every parse error read this way.

- **A repetition nobody names mapped its count to `()`, and that cost 2.7x.**
  `x*` with no binding ran the counting loop and threw the count away with
  `.map(|_| ())`; it now `take`s the loop's text and drops that instead. The
  loop is element for element the same and both discard everything it
  produces, but over 200_000 digits the mapped form measured **504 µs against
  184** (`benches/repetition.rs`). A discarded `digit{1,2}` went 9.7 ns -> 7.4.

- **`text(p)` and `dec<T>(p)` took a run twice.** A repetition of a character
  class already yields the text it matched, so wrapping it in a second `take`
  added a layer for nothing. Codegen emits the run itself now:
  `text(digit{1,2})` costs what `digit{1,2}` costs (14.0 ns against 13.8 for
  the whole `TENTHS` rule) and `dec<i32>(..)` 17.8 against 18.5. Small on its
  own - it is here because the layer would otherwise have grown with the fix
  above, which put a `void(take(..))` inside the `take`: measured 17.7 for
  `text` and 21.1 for `dec` in between the two changes.

- **`benches/repetition.rs` measured a context clone.** It cloned a
  `ParseContext` per iteration, which since the interner's 8 KiB lookup cache
  landed costs ~98 ns to clone and as much again to drop - so every case in
  the file read 166-175 ns, rule or no rule, and no difference between them
  was visible. The benchmark reuses one stream now and its numbers are the
  rules again: an empty rule measures 4.9 ns where the cloning harness said
  166.

- **`text(p)` and `dec(p)` collected what they then threw away.** Their inner
  pattern was generated as if its values were wanted, so `text(digit{1,2})`
  built a `Vec<char>` and `.take()` dropped it - the operators cost exactly
  what they were added to remove, which the benchmark said plainly once it
  measured the generated code instead of a hand-written stand-in (`TENTHS`
  60 ns before, 61 ns with `text`). Their elements are now generated as
  discarded, which is what the grammar already says by naming none of them:
  60 ns -> 30 ns.

- **A repetition whose elements nobody names no longer collects them.** `x*`
  and `x+` without a binding, `x{n,m}` without one, and `count(x)` built a
  `Vec` and then threw it away or asked only for its length. The grammar had
  already said the elements were not wanted - it named none - so
  `rt::repeat_counting` counts instead. Memory goes from proportional to the
  input to constant: over 200 000 elements the peak drops from ~5.2 MB to
  nothing, which `tests/repetition_memory_test.rs` pins with a counting
  allocator. Time, measured with `benches/repetition.rs` on one machine: a
  short repetition roughly halves (`digit{1,2}` discarded 49 ns -> 23 ns,
  `digit*` over five 93 ns -> 34 ns); over 200 000 elements the collecting and
  counting forms are within a few percent of each other. Bounded repetitions
  that *do* bind their elements gained about 12% on the way (`digit{1,2}`
  50 ns -> 44 ns), because the upper bound is now a plain number rather than an
  `Option` unwrapped once per element.

- **An `extern rule` behind an attribute is parseable.** The grammar body chose
  between a rule and an `extern rule` by peeking at the first token, but both
  parse attributes first, so `/// doc` in front of a declaration routed it to
  the rule parser and failed with `expected \`=\``. `ExternRule.attrs` had been
  unreachable since it was written. The choice now looks past the attributes,
  which also makes the attribute check reach an `extern rule`.

- **A rule that only lookahead reaches is no longer checked against a frame
  boundary.** `peek(…)` and `not(…)` consume nothing, so nothing they contain
  can carry the parser past the boundary - but the reachability walk followed
  them anyway and rejected sound grammars (a rule whose body is `multispace0`,
  used only as `peek(BLANKS)` under a `"\n"` frame). The walk that resolves
  `frame_end` still follows lookahead, because `peek(frame_end)` names the
  boundary as much as consuming it does. `check_pattern` had always treated
  lookahead *written inside* a rule this way; the walk now agrees for a rule
  reached *through* it.

- **A context used for a second parse numbered its items from the first one's
  total.** `fold.base` numbers a `par_fold`'s items and is advanced when a
  parse fails; nothing reset it, so the next parse through the same context
  counted from where the last one stopped - `in item 7` for what a fresh
  context called `in item 4`, growing by the item count with every failure.
  That is the case ADR 14 is built for: one long-lived context, several source
  files. `rt::entry` and `rt::entry_framed` now begin by clearing the
  diagnostics engine's working space (`ParseContext::begin_parse`: `fold`,
  `furthest`, `rules`), which is where a parse takes ownership of it.

  The defect was confined to the message - what a parse accepted and returned
  never depended on it - and to `par_fold` rules, since a plain `fold` runs
  untracked. `tests/context_reuse_test.rs` pins both the fix and those
  boundaries, and the tests covering the defect were checked to fail without
  it. See `docs/adr/adr19-one-context-per-parse-not-a-factory.md` §1.

- **`_state` in an action block did not compile, and was detected by a text
  search.** The code generator injects a
  binding for the `ParseContext` when an action names `_state`, and injected
  `winnow::stream::Stateful::state_mut(input)` - a method winnow 0.7 does not
  have (`Stateful` keeps its state in a public field). Every grammar that named
  `_state` in an action failed with `no function or associated item named
  'state_mut'`; no test named it and no document mentioned it, so the breakage
  went unnoticed. The injection is now `&mut input.state`, and
  `tests/state_action_test.rs` covers all three injection sites - a plain
  variant, one with a span binding, and the left-recursive loop body. Note that
  `_state.user_state` is still not usable from an action: a generated rule is
  generic over the state type, so only the context's own fields (the interner
  among them) have a known type there; a grammar that has to touch its user
  state does it in an `extern rule`. The binding is now injected into *every*
  action rather than into those whose token text contains `_state`: that search
  fired on the word inside a string literal or a comment, and made the
  binding's name a hidden part of the API. An action may bind the name itself,
  which shadows the injected one. See `docs/adr/adr18-interning-surface.md` §2.

- **`README.md` documented the wrong return types for two built-ins.** `ident`
  returns `Symbol`, not `String`, and `string` borrows `&'a str` rather than
  allocating a `String`.

- **`Symbol`'s round-trip was off by one, so `resolve` returned the wrong text.**
  `Symbol::from_spur` stored `Spur::into_inner()` (the raw key, already
  `index + 1`) while `into_spur` passed that value to `Spur::try_from_usize`,
  which treats its argument as an *index* and adds one again. As a result
  `InternerContext::resolve` returned the **next** symbol's string, and panicked
  with `Key out of bounds` on the most recently interned one. Both directions now
  go through `Key`'s index representation. The existing interning tests only
  compared symbols to each other, so they passed either way; three tests that
  actually resolve have been added.

- **The braced delimiter pattern `{ … }` generated `]` as its closing token.**
  `Braced` was dispatched with the closing string of the bracketed form, so a
  grammar that matched literal braces parsed the opening brace and its content
  and then failed at the closing one (`unexpected token \`}\``). The bracketed
  and parenthesised forms share the same code path and were correct, which is
  why it survived: nothing tested braces. `tests/delimiter_test.rs`.

- **`count(pattern)` did not compile in any shape.** Bound to a name it was
  emitted as `let n: Vec<_> = …` around a parser that had already mapped to
  `usize`, and the lexical branch emitted
  `::winnow::combinator::::winnow_grammar::rt::…`, which is not valid Rust.
  The feature was documented in `SYNTAX.md` and had no test.
  `tests/count_test.rs`.

- **A repetition could return fewer items than its lower bound.** When the
  element matched without consuming input, the zero-progress guard that keeps
  the loop from spinning also ended it - below `min`. `("a"?){3}` reported
  success with zero items. An empty match now counts towards the minimum (as
  in a regex, where `(a?){3}` matches the empty string) and the guard only
  stops the loop once `min` is reached. `repeat_recording` is now the
  open-ended case of `repeat_recording_bounded` rather than a copy of it, so
  `*` and `+` get the same fix.

- Parser parameters of generic rules (`list<T>(item)`) are substituted; missing
  type parameters are inferred from the argument.
- A whitespace cycle (`WS -> comment -> WS` through a syntactic comment rule)
  is reported at macro time instead of overflowing the stack.
- Action blocks may contain statements (`-> { let x = …; x }`).

### Added

- **`name:peek(p)` binds what a lookahead matched** without consuming it:
  `n:peek(usize) if(n < 10) …` reads a number to decide an alternative and
  leaves it for the pattern that reads it. The value is `p`'s, as `name:p`
  would bind it; it was computed before and thrown away, so the binding costs
  nothing. A binding *inside* a lookahead - `peek(name:p)`, `not(name:p)` -
  is now an error at the binding. The parser accepted it before, the
  generated code dropped it, and the action failed with `cannot find value`.
  `not(…)` still cannot be bound: it succeeds only where nothing matched.

- **`hex_digit` built-in** — one hex digit (`0`-`9`, `a`-`f`, `A`-`F`) as a
  `char`, next to `hex_digit0`/`hex_digit1`'s greedy runs, as `digit` stands
  next to `digit1`. The greedy runs cannot express a fixed-width hex field;
  `"\\x" hex_digit{2}`, `"\\u" hex_digit{4}` or a colour `"#" hex_digit{6}`
  can. It is a character class like `digit`: `hex_digit*` and `hex_digit{m,n}`
  yield the text they matched (`&'a str`), and it is tested as one byte
  (`rt::hex_digit`) rather than decoded. In a lexical rule it takes the same
  indexed match as `digit` (ADR 24 §8) - alone, optional (`hex_digit?`) or as
  a bounded run - beside literals and decimal digits; `dec<T>` stays base 10
  and keeps `rt::dec` over hex digits. A grammar's own rule named `hex_digit`
  is still the one meant. Tests in `tests/hex_test.rs` and
  `tests/fixed_run_test.rs`.
- **Values in the grammar: arguments, bounds and guards** (ADR 26). A typed
  parameter and a binding written earlier in the sequence are values, and
  where one is named a call argument (`inner(m)`, `block(n = m + 1)`) or a
  repetition bound (`" "{n}`, `" "{0, n - 1}`, `byte{len as usize}`) is a Rust
  expression over it; `if(cond)` and `if(cond, "message")` match nothing and
  fail, as a backtrack, where the condition does not hold. A named argument
  for a typed parameter is a value even without one (`c = Ctx::BlockIn`,
  `n = -1`). Raised by a YAML parser: its block structure is indentation, and
  its specification is written as productions that take it as a parameter -
  `tests/yaml_indent_test.rs` writes a subset of it that way, with detected
  indentation, `seq-spaces(n, block-out)` and compact sequences. Unlike a
  stack in the state, a value is an argument of the generated function, so a
  branch that loses takes it with it. A grammar that names no value generates
  what it did before (`tests/values_test.rs`, `tests/ui/values.rs`).

- **A grammar over bytes: `input bytes;`** (ADR 25, #24). A grammar that
  declares it reads `&[u8]` - every rule takes `ParseBytes<'a, S>`, the same
  context over `LocatingSlice<&'a [u8]>`, and `frames_<rule>` and
  `parse_<rule>_pieces` take `&[u8]` - and checks as UTF-8 only what becomes
  text, where it becomes text: `text(p)`, `intern(p)` (only on an interner
  miss: `Interner::lookup_bytes`, defaulted, overridden by the context's lookup
  cache), and `raw_ident`, `string` and `char`, which decode with validation.
  Literals, ASCII classes, the whitespace skip, frame boundaries and `eof`
  compare bytes and are not checked; an ASCII class still yields `&'a str`.
  New: `bytes(p)` (byte grammars only), the unchecked `&'a [u8]` a pattern
  consumed, and `byte` (byte grammars only), one raw `u8`; `until(t)` and
  literals yield bytes there, while `any` decodes one character with
  validation and yields `char` as in a text grammar (Nikaia ADR-366 D2). A bad byte is a
  cut at its absolute offset, `invalid UTF-8 at byte N: 0xXX`, also across the
  pieces of a `par_fold`; `ParseError::render` and `line_column` take text or
  bytes and show bytes that are not UTF-8 lossily. A grammar without the
  declaration generates what it generated before. The runtime's stepping and
  recording helpers are generic over the slice (`rt::Slice`, `rt::Input`), the
  ones that yield what they matched are written again over bytes in
  `rt::bytes`. For an implementer: `ErrorCore` has a new field
  (`invalid_utf8`), `Diagnostics` and `Interner` a new method each, both
  defaulted. `tests/byte_input_test.rs`, `tests/ui/input.rs`.

- **`Symbol` is `Ord`** (`PartialOrd`, `Ord`), so it can key a `BTreeMap` or `BTreeSet` without going through the resolved text. The order is the interner's first-seen order - not alphabetical, and not stable across interners or runs - so use it only where the iteration order is not observable, and sort by resolved text for output. `tests/symbol_ord_test.rs`.

- **A run of nothing is answered before the word loop is entered** (`TODO.md` §5, now closed). `AsciiClass::run` scans eight bytes at a time, and it paid that whole setup - eight bytes read, a mask built, a count of trailing zeros divided - to report that the very *first* byte is not in the class. Testing that byte first costs 6 instructions where the run is real and saves 22 where it is not.

  It is worth it because of who calls this: the implicit whitespace skip runs between every pair of elements of every syntactic rule, and in a language written without gratuitous blanks most of those find nothing, so a parse pays at least one empty run per token. Callgrind, same source and flags, so the numbers do not depend on the machine: **Nikaia's compiler parsing 2 000 small functions goes 281.6 M instructions to 233.7 M, which is 17%**; its 1BRC example over 200 000 rows goes 123.6 M to 120.0 M, against 119.4 M for a build with no word scan at all - so the guard recovers seven eighths of what the scan costs there while keeping everything it buys on long runs.

  The item this closes had estimated the word path at ~30 instructions against ~4-5 per character, break-even at six to eight characters, and proposed a threshold in the code generator. Measured, the per-character loop is ~7 a character and the word path's fixed cost is 9 above it: **the crossover is at three characters**, and a class that always matches exactly one is written as `digit`, which is a `one_of` and never reaches this code. There is no threshold worth having, and the cost was somewhere else.

- **A parse error prints the line it is about, with a caret under the token**
  (ADR 15, point 13). `render(source)` said `at line 3, column 5` and left the
  reader to go and find line 3 - true, and half a diagnostic. It now reads

  ```text
  expected `}`; found unexpected token `temp` at line 3, column 5
     3 |     temp: f64,
             ^^^^
  note: also possible here: `,`
  in struct_item
  ```

  The caret is as wide as what was *found* when the token really is the text at
  that offset, and one character otherwise - `found` is a rendering (`newline`
  for a `\n`), so it is used as a width only when it matches verbatim. This
  costs a backward scan for one newline, on the path where the parse has already
  failed; `Display`, which has no source to scan, is unchanged.

  Four cases the tests pin because getting the caret under the right character
  is not obvious in any of them: a **tab**-indented line has its own leading
  characters reproduced rather than measured, since what a tab is worth is the
  terminal's business; the column counts **characters**, so a non-ASCII word
  before the position does not shift it; a **line too long to print** is
  windowed around the position with `…` at the cut ends, because a minified
  document is one line and a caret four thousand columns to the right is not a
  diagnostic; and at the **end of input** the caret goes where the missing
  character would be.

- **`span::caret(source, offset, width)` and `SpanExt::caret(source)`**, the
  same two lines for any offset or `@` span a grammar produced - a diagnostic
  about a value the parse *succeeded* on gets what a parse error gets. A span
  crossing a line break underlines to the end of its first line: that is where
  the reader has to look.

- **`ParseContext::expect_distinct_keys(n)`**: size the interning cache for the
  parse in front of you. The default 512 slots are sized for a compiler's
  identifier stream, where a few words are hot, the table is direct-mapped and
  a displaced entry is simply interned again. An aggregation over data is the
  other shape: 1BRC has 413 distinct station names, so displacement is the
  *common* case and every miss falls through to a shard lock and a hash -
  measured at 617 instructions per row against 514 for a plain fast-hashed map,
  which is the cache costing more than it saves.

  How many distinct keys a parse will see is the caller's knowledge, not the
  library's, which is why this is a method and not a heuristic. The table takes
  the next power of two at or above `2 * keys` - direct-mapped with no
  collision handling, half empty is what keeps most keys in a slot of their own
  - clamped to 64..=65 536 slots. It empties rather than rehashes: a lost entry
  costs one interner call, and rehashing would cost more than that for every
  entry nobody looks up again.

  **And what it is worth, measured since.** Callgrind over `intern(until(";"))`
  on 100 000 rows, sized against unsized: at 413 distinct keys it saves **one**
  instruction per row, at 5 000 it saves **60**. The default 512 slots already
  holds 1BRC's 413 stations without thrashing, so sizing for that parse buys
  nothing - and the 617-against-514 above, which rejected keying the aggregation
  by `Symbol` at all, was not an artefact of an unsized cache. The win starts
  where the key count passes the default by an order of magnitude, and the
  documentation says so rather than leaving the reader to guess.

  **A clone keeps the size.** `parse_<rule>_pieces` gives every piece a clone
  of the context, and a clone of the cache came back at the default 512 slots -
  so a context sized for 5 000 keys parsed every piece of a `par_fold` unsized,
  without a word. A clone is still empty; it now has the size it was cloned
  from.

- **A rule may be labelled: `rule expr -> i64 # "expression" = …`.** The same
  syntax after an alternative already named that alternative; between a rule's
  return type and its `=` it names the rule, and stands in for every
  alternative at once. That is the case the per-alternative form cannot reach -
  a rule with a dozen alternatives has a dozen labels and still no word for
  what it is, so `x` where an expression belongs reports a dozen token
  spellings. It now reports `expected expression`.

  As with the per-alternative form, it substitutes only where the rule failed
  **at its own starting position**: `(1` gets past the `(`, so the message that
  names the missing `)` is the more informative one and stays.

  One thing had to move for it to work at all. A syntactic rule skips
  whitespace at its start, and that skip used to be generated inside each
  alternative - so a failure sat past the blanks, the offsets did not match and
  a label could never substitute. For a labelled rule the skip is hoisted out
  of the label, which is also once instead of once per alternative.
  `tests/rule_label_test.rs` pins all four cases, the whitespace one included.


- **A character class is scanned eight bytes at a time.** `digit1`, `alpha1`,
  `hex_digit*`, `oct_digit*`, `binary_digit*`, `space*`, `multispace*`,
  `raw_ident`/`ident` and the implicit whitespace skip go through
  `winnow_grammar::ascii::AsciiClass` instead of a `char` predicate: one
  register comparison per eight bytes rather than one test per character. On a
  long run that is ~8x (1.31 -> 10.4 GiB/s over 200 000 digits); on the short
  runs a real format has it is smaller but never negative, and an
  identifier-heavy grammar parses ~9% faster end to end
  (`benches/deferred.rs`, `benches/interning.rs`).

  Nothing in the DSL changes. The scan cannot stop inside a character - an
  ASCII class contains no byte `>= 0x80`, so it stops at or before a multi-byte
  character and the slice it cuts is valid UTF-8 by construction. `raw_ident`
  is Unicode alphanumeric and builds exactly one `char` where a byte says it
  must: decoding is deferred to the position that needs it, not removed. See
  `docs/adr/adr23-deferred-decoding.md`; the word scan is checked against the
  byte-by-byte definition for every class, every byte value and every offset in
  a word (`tests/ascii_scan_test.rs`).

- **`dec<T>(p)`: the text `p` matched, read as a number.** `dec<i32>(digit{1,2})`
  where the action used to fold characters by hand. Not a faster way to parse a
  number - measured, it costs what `text(p)` plus that fold costs
  (`benches/repetition.rs`) - but the fold is no longer written out at every
  numeric field, and a value the named type cannot hold becomes a parse error
  that says "number too large to fit in target type" instead of wrapping in
  release and panicking in debug. That reason is why it is not winnow's
  `parse_to`, which discards the `FromStr` error and reports a bare position.
  The type is the one the call names, through the generics a call already
  takes; without one it is inferred. It costs about 5 ns more than `text(p)`
  and the same fold in the action, `str::parse` validating more than two bytes
  need - which is the price of the two properties above, not a saving.

- **`text(p)`: what was matched, not what was parsed.** Runs `p` and hands back
  the input it consumed as `&'a str`, borrowed from the input - no allocation,
  whatever `p` is. Several patterns are a sequence, not several arguments, so
  `text(digit{2} raw_ident)` captures both and the whitespace between them is
  whatever it would be outside the `text`.

  It settles an inconsistency the language already had: `digit1` yields
  `&'a str` and `digit{1,2}` a `Vec<char>`, though both are a run of digits.
  That is why `intern(until(";"))` worked and `intern(digit{3})` could not - a
  `Vec<char>` is no `AsRef<str>`. `intern(text(digit{3}))` now does.

  It is also where the 1BRC temperature's time was: `TENTHS` written with
  `text(digit{1,2})` instead of a `Vec<char>` measures 60 ns -> 30 ns over
  three runs (`benches/repetition.rs`, one machine) - half the rule, and below
  the same thing written by hand. The whole difference is not copying two
  characters onto the heap.

- **An attribute a rule carries must be one the generator reads.** `#[frame(…)]`
  and doc comments are it; anything else is now a spanned error instead of
  being dropped in silence, so a typo (`#[frmae(boundary = "\n")]`) no longer
  leaves a rule quietly not a frame. Doc comments are forwarded to the
  generated parser rather than discarded. The check found three of these in
  this repository's own tests and one in `SYNTAX.md`: `#[lexical]`, which
  never did anything - a rule is lexical because its name starts with a
  capital - and two `#[allow(dead_code)]` on `WS`, which the generator already
  emits itself. **Migration**: delete the attribute; none of them had an
  effect. `#[allow(…)]` is not forwarded, deliberately - the generated module
  already allows the lints a grammar runs into, and each forwarded attribute
  would be a promise about which of the generated items it lands on.

- **`winnow`'s `simd` feature is enabled**, so the scans behind `until(…)` and
  `recover(…)` go through `memchr` as this crate's own documentation already
  said they did. Without it, `find_slice` compiles to the portable fallback -
  a byte-at-a-time `position` for a single byte and a naive substring search
  for a literal - and no amount of prose about SIMD made that true. Measured
  over 8 MiB of `until(";" | frame_end)` records in release on one machine:
  **11.0 ms -> 6.7 ms**. Nothing about behaviour changes; `memchr` joins the
  dependency tree through `winnow`.

- **`intern(pattern)`: a `Symbol` from any text a grammar can parse.** ADR 18.
  Interning used to be reachable only through `ident`, so a grammar that wanted
  a symbol for a field value, a quoted string or a rule of its own had to leave
  the DSL. `intern(p)` runs `p` and interns what it yields (anything
  `AsRef<str>`): `intern(until(";"))`, `intern(string)`, `intern(my_rule)`.
  **`ident` is now exactly `intern(raw_ident)`** - the same combinator
  (`rt::intern`), not a second copy of it. `intern` normalises nothing; an
  action block reaching the context as `_state` is where normalising belongs.
  `intern` with any other number of arguments is a compile error pointing at
  the word `intern`. It is also the first built-in besides `separated` and
  `repeated` to take a positional argument, which is a hard-coded list in the
  grammar parser because parsing runs before the backend is known; an arity on
  `BuiltIn` is the general fix (`feature-requests.md` §1).

- **`winnow_grammar::span`: byte offsets, and the place they name.** A `@`
  binding yields a `Range<usize>` and keeps doing so - offsets are what
  `LocatingSlice` knows, they cost nothing and they slice the source, while
  line and column cannot be computed without the source at all. That step now
  has a home: `line_column(source, offset)`, and a `SpanExt` for
  `Range<usize>` with `text(source)` and `line_columns(source)`.
  `ErrorCore::line_column` calls the same function, so a span and a message
  cannot disagree about where something is. Spans are also documented in
  SYNTAX.md for the first time, `@` and `@=` both.

- **`recover(…)` keeps what it swallowed.** It was
  `alt((body.map(Some), (skip, sync).map(|_| None)))`, which discarded the
  failure where it was produced, so a parse could recover from ten errors and
  report none of them. `ParseContext::recoveries` now counts them - in both
  passes, so it is there after the successful parse that a recovering one is -
  and `ParseContext::recovered` holds the errors themselves wherever the
  diagnosing engine ran. Under the default `Diagnose::Replay` a recovering
  parse succeeds on the fast pass alone, which has no error object to keep:
  the count says that something was recovered, `Diagnose::Eager` says what.
  A cut inside the recovered rule is still fatal, as it was.
  - Replaying automatically when the count is non-zero is ten lines in
    `rt::entry` and deliberately not taken: it would make a successful parse's
    cost depend on its input, which ADR 17 promises it does not. The count is
    what would make it possible if the two-step proves clumsy.

- **`interner I;`: `ident` and `intern(…)` use the interner the grammar names**
  (ADR 22). A grammar could already put an interner of its own in its state and
  reach it from a hand-written parser; what it could not do was make the
  language's own interning operators use it, since those compiled to
  `ParseContext::intern`. Now they compile to the declared one.
  - `winnow_grammar::Interner` is the trait - `intern(&mut self, &str) -> Symbol`
    and `resolve`. **`Symbol` stays the identity type**, so no rule's return
    type changes, and `Symbol::from_index` is public because an implementation
    outside this crate has to produce symbols. A slot table's slot number *is*
    that id.
  - A bound, not a type parameter, like `state T;` - so one state carries both
    declarations and two grammars with different interners run over one
    context. A grammar that declares nothing is unchanged, cache included.
  - A declared interner does not go through the context's lookup cache: the
    cache belongs to the built-in interner, which it knows how to invalidate,
    and an interner whose lookup is already a slot index has nothing to gain.
  - Why it matters beyond speed: whether the interner can be shared across the
    pieces of a `par_fold`, whether it must be thread-safe, and whether a merge
    has to remap identities are all consequences of *which* interner is in the
    context - one choice that ADRs 14, 19 and 21 had each answered separately.

- **A grammar that never interns no longer pays for an interner.** Building a
  `ParseContext` cost **1.35 µs**, essentially all of it
  `InternerContext::new()` - a `ThreadedRodeo` is a sharded map and allocates
  every shard - and every grammar paid it, whether or not it ever wrote `ident`
  or `intern(…)`. The map and the lookup cache are both built on first use now:
  **a context is 46 ns**, the interner alone 32 ns, and parsing `42` with a
  fresh one went from 1.44 µs to 59 ns.
  - The check on the interner is one relaxed atomic load, and it sits on the
    path the cache already misses. The cache's own check is a length load with
    the allocation outlined behind `#[cold]`: written inline it cost ~6% of the
    hit path, because a `vec![…]` in the hot function keeps it from being
    inlined.
  - `benches/context.rs` measures it. Cloning a context is still what to do -
    a clone shares the interner - but it is no longer 28x cheaper than
    building one.

- **The `ahash` cargo feature**, and the first documentation of any of them.
  With it the interner hashes with `ahash::RandomState` instead of std's; both
  are seeded per process, and `ahash` is faster on the short keys an interner
  sees - **15-28% on the interner itself**, on a lookup, an insert and the
  cache's fallbacks alike. It does not measurably change a parse: the lookup
  cache is what a parse hits, and across repeated runs the parse benchmarks
  moved between -5% and +9%, which is noise rather than a result. Off by
  default; README now has a *Cargo features* table (`rayon`, `ahash`, `trace`),
  which nothing had documented before.
  - The hasher is a feature rather than a type parameter on purpose: a
    parameter would land in `ParseContext` and from there in every generated
    signature, for a choice with two sensible answers. An interner of a
    different *kind* is `state T;`, not this knob.

- **A lookup cache in front of the interner.** `ParseContext` carries a
  direct-mapped table of 512 slots (8 KiB), and `ParseContext::intern` - what
  `ident` and `intern(…)` call - answers from it before asking the interner.
  A hit costs **9.4 ns against 22.9**, and a parse of identifier-heavy input
  runs **43% faster** end to end (`benches/interning.rs`). A miss falls
  through; the interner remains the only authority on what a `Symbol` is, so
  the cache cannot make one wrong - `tests/interning_test.rs` checks that,
  including words that share their first eight bytes, slots displaced 4000
  times over, a context whose interner is replaced, and a clone.
  - `_state.intern(…)` in an action is the cached path;
    `_state.interner.intern_string(…)` still goes straight to the interner and
    returns the same symbol.
  - `ParseContext` gains a `#[doc(hidden)]` field for it. Code that builds the
    struct with `..Default::default()` is unaffected.

- **`state T;`: a grammar declares the state it needs** (ADR 20). Until now
  nothing a grammar could express touched `user_state`: rules are generic over
  the state type, so `_state.user_state` had type `S` in an action, and a
  hand-written parser - called from that same generic code - could not name a
  concrete state either. A grammar now declares one, and an action reaches it
  as `_state.user()`.

  The declaration is a **bound, not a substitution**: rules stay generic and
  require only that the state provides a `T`, so a state that *is* a `T`
  satisfies it with nothing to write, and one composite state serves several
  grammars at once by implementing `StateOf<T>` for each. Nothing existing
  changes - a grammar that declares no state generates what it generated
  before, `parse_<rule>_pieces` and its `new_context` closure included.

  With it: `winnow_grammar::StateOf`, `ParseContext::with_state` and
  `with_state_and_interner` (`Default` is not required of a state), and
  `testing::WinnowTestExtWith::parse_test_in(state, input)` beside the
  `()`-fixed `parse_test`. A state that provides nothing of the sort is
  rejected in the grammar's own words rather than as an unresolved type
  parameter. This is what makes the 1BRC shape expressible: a hand-written
  parser assigns slots out of the declared state and the fold aggregates by
  them - `tests/state_test.rs`.

- **`Symbol::index()`, and `InternerContext::len()`/`is_empty()`.** A symbol's
  position in its interner is dense, zero-based and assigned in first-seen
  order, so the `n` distinct strings an interner holds have the indices `0..n`.
  That makes a symbol the row number for a caller's own `Vec` of accumulated
  data - the aggregation shape, with no second lookup - and `len()` is the size
  that `Vec` needs. The number was there all along (`Symbol` stores
  `index + 1`); only `#[doc(hidden)]` conversions could reach it. The contract
  is documented with it: the index means nothing outside the interner that
  produced it, it depends on the order strings were first seen, and it is not
  to be persisted.

- **Benchmarks.** `benches/interning.rs` measures interning where it happens -
  the interner alone, an identifier-heavy grammar, and the 1BRC shape with
  `intern`, sequential and cut into pieces. `benches/where.rs` takes a single
  `intern_string` apart: of ~21 ns, ~14 ns is hashing and probing, ~6 ns the
  dashmap shard lock. Its header reasons from those numbers - including three
  hasher replacements that measured *slower* than the default, and the lookup
  cache that took all of it instead.

- **`extern rule` is documented.** The declaration existed and worked - a
  hand-written parser reaches `i.state.interner` like any generated one - but
  appeared in no document. SYNTAX.md gains the section, including the signature
  it needs (`fn(&mut ParseInput<'a, S>) -> Result<O, ParseError>`, not
  `ErrMode<ParseError>`) and the note that it runs in both passes of ADR 17.
  `tests/extern_rule_test.rs` pins the documented shape.

- **The shared interner of ADR 14 has a worked example and a test.**
  `parse_<rule>_pieces` calls its `new_context` closure once per piece, so
  `ParseContext::default` - what every call site passed, including the
  documentation - gives each piece an interner of its own, and symbols from two
  pieces are not comparable: two different words can share an id, one word can
  have two, and nothing fails. `tests/shared_interner_test.rs` shows the closure
  that clones one interner into every piece, and pins the fresh-per-piece
  behaviour beside it; `SYNTAX.md` gains the condition next to its
  `parse_FILE_pieces` example. ADR 18 §3.

- **`#[frame]` and `par_fold(rule, init, step, merge)`: parsing in pieces.**
  ADR 16. A rule marked `#[frame]` claims it can be found from any offset by
  scanning to the next boundary (the literal it ends in, or
  `#[frame(boundary = "\n")]`). The claim is **checked, never repaired**: every
  rule reachable from the frame is walked, and each thing that consumes input
  is *safe* (a literal without the boundary, a built-in whose alphabet cannot
  include it, lookahead, an `until(…)` whose terminator covers the boundary)
  or *rejected* with the rule and pattern named (a literal containing the
  boundary, `any`, `multispace0`, the implicit whitespace of a syntactic rule,
  an `until(…)` that does not cover the boundary — the message says
  `until(… | frame_end)` — and `recover(…)`). Nothing changes what a pattern
  means: the parser of a rule is the same whether or not a frame reaches it.
  **`frame_end`** is a new built-in naming the boundary of the enclosing
  frame — written once in the attribute, referenced in the rules, resolved
  statically (an error outside every frame, or under two boundaries).
  `#[frame(…, unchecked)]` skips the walk, greppably. A frame must end in its
  boundary. `par_fold` is `fold` plus a merge over a frame rule, must be the
  whole body of its rule, and its entry point — alone among the rules — skips
  no whitespace, so that a piece parses exactly as the same bytes do in the
  sequential parse. Generated next to the parsers: `frames_<RULE>(input, n)`,
  `merge_<RULE>(a, b)`, and `parse_<RULE>_pieces(input, new_context, how)`
  with `how: rt::Parallelism` (`Off`, `Pieces(n)`, `Auto`), which cuts,
  parses, merges and reports a piece's error at its offset in the whole
  input; with the new optional **`rayon` feature** the pieces run on rayon's
  global pool, without it in sequence with the same result. The split is byte
  based (`rt::frames_bytes`) and `rt::frames` its `&str` view. The attribute is
  a keyed list so the formats the check cannot see through yet (quoted fields,
  start patterns, escapes, a scanner of one's own — ADR 16 §5) get keys rather
  than a second syntax. `tests/frames_test.rs`, `tests/ui/frames.rs`.
  Validation returns its analysis (`validator::Validated`, carried by
  `ParsedGrammar`) and the generator consumes it, so the frame check runs
  once.
- **`until(…)` takes an alternation, and a few fixed alternatives are scanned
  in one pass**: `until(";" | frame_end)`, `until("," | line_ending)` — up to
  three needles via `memchr2`/`memchr3` (`rt::scan_to_any`). More than three,
  or an alternative that is not a fixed string, take the position-by-position
  path.
- **`until` and `recover` scan for a fixed terminator** instead of running the
  terminator's parser once per character. A literal terminator, and the built-in
  `line_ending`, are found with `find_slice` — `memchr`, so SIMD where the target
  provides it and the same word-at-a-time trick in portable code where it does
  not, with no `unsafe` in this crate; `until(eof)` is the rest of the input
  with no search at all. Measured over 4 MiB in release, on this machine:
  `until(";")` **2.1 s → 2.7 ms**, `until(line_ending)` **3.7 s → 2.6 ms**, a
  `recover` skip **2.1 s → 2.0 ms**.
  - This is the skip in `recover` as well, which is the expensive half of error
    recovery and is reached exactly when a file has many errors (the
    open item about the byte-by-byte skip).
  - `line_ending` is two shapes rather than one literal, so the scan finds `\n`
    and then looks at the byte before it: `\r\n` is left whole, a bare `\r`
    stays ordinary text, and an earlier `\n` is not skipped past — which
    scanning for `"\r\n"` would do.
  - A terminator that is not a fixed string keeps the old position-by-position
    path and now yields the same value as the scanned ones. `until` and
    `recover` share one skip generator, so they cannot drift apart.
  - A rule of the grammar's own named `line_ending` or `eof` is that rule, not
    the built-in — the precedence rule calls already had — and takes the slow
    path.
  - Behaviour otherwise unchanged: the terminator is not consumed, and its
    absence consumes to the end of the input rather than failing. Tests in
    `tests/scan_test.rs`, including the UTF-8 boundary case — the scan works in
    byte offsets.
- **Bounded repetition `p{n}` / `p{n,}` / `p{n,m}`.** `*` and `+` say *unbounded*,
  so a grammar had no way to state a width a format actually fixes — and a
  backend that specialised for a fixed width anyway would be inventing a
  constraint the grammar never made. Bounds are greedy and possessive like the
  existing repetitions (`rt::repeat_recording_bounded`, sharing their handling of
  progress, backtracking and error recording): at the upper bound the repetition
  simply stops and whatever follows sees the rest of the input; below the lower
  bound the element's own error is the failure. An element that can match the
  empty input still owes the lower bound — `("a"?){3}` matches the empty input
  three times. A malformed bound is rejected at the bound itself (`{3,1}`,
  `{0}`, `{1,2,3}` — see `tests/ui/bounds.rs`).
  **Disambiguation:** a brace group is still the braced-delimiter pattern; only
  one whose content starts with an integer is read as a bound. The group that
  loses its bare form — braces around an integer literal — gets the keyword
  form `brace(2)`, the same escape hatch `( … )` has in `paren( … )`: a
  delimiter carries a keyword form for as long as its bare form means something
  else. (In this backend nothing was lost either way: `literal(2)` does not
  compile against `&str` input, so a brace group holding a bare integer never
  built. The keyword form is what makes the rule hold for a backend where
  integer literals are matchable tokens.) Documented in `SYNTAX.md`; tests in
  `tests/bounded_repetition_test.rs` and `tests/delimiter_test.rs`.
- **`brace(pattern)`** — the keyword form of the braced delimiter, mirroring
  `paren(pattern)`.
- **`digit` built-in** — a single digit (`char`), next to `digit1`'s greedy run
  of them. Fixed-width numeric formats need the single-character terminal:
  `digit{1,2} "." digit` is the shape a bounded repetition is for, and `digit1`
  would have swallowed the whole run before the bound could count anything.
- **`fold(rule, init, step)`** — a repetition that threads an accumulator rather
  than collecting into a `Vec`. `repeat`/`*` must materialise every item, which
  makes the collection, not the parse, the memory cost on large inputs; a fold
  reduces as it goes and runs in constant space. It shares `repeat`'s handling of
  progress, backtracking and error recording (`rt::fold_recording`), and like
  `rule*` it matches zero occurrences, so empty input yields the initial
  accumulator. Documented in `SYNTAX.md`; tests in `tests/fold_test.rs`.
- **Variant labels take effect.** `# "…"` used to be parsed and dropped; now the
  name becomes the expectation when the alternative fails at its boundary.
- **Built-ins name their expectation** (`identifier`, `integer literal`, …).
- **List items carry their index** (`in item 2`).
- **`ParseError::render(source)`** for line and column when using `parse_next`.
- **Inline Grammars**: Support for defining grammars directly in Rust code using `grammar!`.
- **EBNF Syntax**: Sequences, alternatives (`|`), optionals (`?`), repetitions (`*`, `+`), and groups (`(...)`).
- **Winnow Backend**: Generates efficient `winnow` parsers (`ModalResult<T>`).
- **Whitespace Handling**: Automatic whitespace skipping using `multispace0`.
- **Left Recursion**: Automatic compilation of direct left-recursive rules into loops.
- **Rule Arguments**: Support for passing arguments to rules.
- **Span Tracking**: Support for capturing spans with `@` syntax (using `LocatingSlice`).
- **Built-in Parsers**: `ident`, `integer`, `uint`, `string`, `char`, `hex_digit0`, `hex_digit1`, `oct_digit0`, `oct_digit1`, `binary_digit0`, `binary_digit1`, `float`, `space0`, `space1`, `line_ending`.
- **External Rules**: Support for calling custom or external `winnow` parsers.
- **Cut Operator**: Support for the cut operator `=>` to control backtracking.
- **Diagnostics**: Compile-time detection of indirect left recursion and unreachable alternatives (via `syn-grammar` 0.7).
- **Group Bindings**: Support for bindings on groups (e.g. `x:(a | b)`).
