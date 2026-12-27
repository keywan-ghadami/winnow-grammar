//! `recover(rule, sync, |e, at| …)`: a value for what failed (Nikaia #5074).

use std::ops::Range;
use winnow::stream::LocatingSlice;
use winnow::Parser;
use winnow_grammar::{grammar, Diagnose, ParseContext, ParseError, ParseInput};

const MODES: [Diagnose; 3] = [Diagnose::Replay, Diagnose::ReplayInPlace, Diagnose::Eager];

#[derive(Debug, Clone, PartialEq)]
pub enum Stmt {
    Let(i64),
    Block(Vec<Stmt>),
    Broken(Said, Range<usize>),
}

/// What an error says, without the source.
#[derive(Debug, Clone, PartialEq)]
pub struct Said(usize, String);

fn said(e: &ParseError) -> Said {
    // The error carries the line it is on and is in the whole input's
    // positions.
    Said(e.offset, e.render_excerpt())
}

fn broken(e: ParseError, at: Range<usize>) -> Stmt {
    Stmt::Broken(said(&e), at)
}

fn context(diagnose: Diagnose) -> ParseContext<()> {
    ParseContext::<()> {
        diagnose,
        ..Default::default()
    }
}

fn at_len(at: Range<usize>) -> &'static str {
    ["", "1", "2", "3"][at.len()]
}

grammar! {
    grammar Block {
        pub block -> Vec<Stmt> = "{" xs:recover(stmt, ";", |e, at| Stmt::Broken(said(&e), at))* "}" -> { xs }
        // Nothing recovered: the error the parse ends with.
        pub strict -> Stmt = "{" stmt* s:stmt "}" -> { s }
        pub one -> Stmt = s:stmt -> { s }
        stmt -> Stmt = "let" n:NUM ";" -> { Stmt::Let(n) }
        NUM -> i64 = n:dec<i64>(digit+) -> { n }

        pub plain -> Vec<Option<Stmt>> = "{" xs:recover(stmt, ";")* "}" -> { xs }

        // A cut in the body, whose second alternative would match `let x;`.
        pub cut -> Vec<Stmt> = "{" => xs:recover(cut_stmt, ";", broken)* "}" -> { xs }
        cut_stmt -> Stmt =
            "let" => n:NUM ";" -> { Stmt::Let(n) }
          | "l" raw_ident ";" -> { Stmt::Let(-1) }

        // The synchronization point stays for what follows.
        pub peeked -> Vec<Stmt> = xs:ended* -> { xs }
        ended -> Stmt = s:recover(bare, peek(";"), broken) ";" -> { s }
        bare -> Stmt = "let" n:NUM -> { Stmt::Let(n) }

        // Within one another: the inner one catches first.
        pub nested -> Vec<Stmt> = xs:recover(group, "!", broken)* -> { xs }
        group -> Stmt = "[" => xs:recover(stmt, ";", broken)* "]" -> { Stmt::Block(xs) }

        // The body written in place, with a cut of its own.
        pub INLINE -> usize = xs:recover(("a" => ";"), ";", |_, at| ("", (), at_len(at)))* -> {
            xs.iter().filter(|x| x.0.is_empty()).count()
        }

        pub refused -> Vec<Stmt> = xs:recover(small, ";", broken)* -> { xs }
        small -> Stmt = "let" => n:NUM ";" -> {
            if n > 9 {
                return Err(::winnow::error::ErrMode::Cut(
                    <__WgEr as ::winnow_grammar::error::Diagnostics>::refusal(input, "too big"),
                ));
            }
            Stmt::Let(n)
        }
    }
}

/// A parse in every mode: all agree, on the value and on the recoveries, or
/// on the error.
macro_rules! parsed {
    ($rule:expr, $src:expr) => {{
        let mut all = MODES.map(|mode| {
            let mut stream = ParseInput {
                input: LocatingSlice::new($src),
                state: context(mode),
            };
            let r = $rule.parse_next(&mut stream);
            (r.map_err(|e| said(&e)), stream.state.recoveries)
        });
        for other in &all[1..] {
            assert_eq!(all[0].0, other.0);
            if all[0].0.is_ok() {
                assert_eq!(all[0].1, other.1);
            }
        }
        std::mem::replace(&mut all[0], (Err(Said(0, String::new())), 0))
    }};
}

/// The offset, the first line of the message and the text of each value that
/// stands for a failure.
fn failures<'s>(src: &'s str, xs: &[Stmt]) -> Vec<(usize, String, &'s str)> {
    xs.iter()
        .filter_map(|x| match x {
            Stmt::Broken(Said(at, text), range) => Some((
                *at,
                text.lines().next().unwrap().to_string(),
                &src[range.clone()],
            )),
            _ => None,
        })
        .collect()
}

#[test]
fn a_failed_item_is_what_the_closure_returns() {
    let src = "{ let 1; let x; let 3; }";
    let (xs, recoveries) = parsed!(Block::parse_block(), src);
    let xs = xs.unwrap();
    assert_eq!(xs.len(), 3);
    assert_eq!((&xs[0], &xs[2]), (&Stmt::Let(1), &Stmt::Let(3)));
    let expected = "expected a digit; found unexpected token `x` at line 1, column 14";
    assert_eq!(
        failures(src, &xs),
        [(13, expected.to_string(), "let x;")],
        "the range begins where the item did, after the blank"
    );
    assert_eq!(recoveries, 1);
    // Without the closure, as ever.
    let (xs, _) = parsed!(Block::parse_plain(), src);
    assert_eq!(xs.unwrap(), [Some(Stmt::Let(1)), None, Some(Stmt::Let(3))]);
}

#[test]
fn the_error_is_the_one_the_parse_would_have_ended_with() {
    let src = "let x;";
    let mut stream = ParseInput {
        input: LocatingSlice::new(src),
        state: context(Diagnose::Replay),
    };
    let thrown = Block::parse_one().parse_next(&mut stream).unwrap_err();
    let (xs, _) = parsed!(Block::parse_block(), "{\nlet x;\n}");
    let Stmt::Broken(Said(at, text), _) = &xs.unwrap()[0] else {
        panic!()
    };
    assert_eq!(*at, thrown.offset + 2);
    let thrown = thrown.render(src).replace("line 1", "line 2");
    let thrown = thrown
        .replace("   1 |", "   2 |")
        .replace("in one", "in block");
    assert_eq!(*text, thrown);
}

#[test]
fn a_cut_in_the_body_commits_within_it() {
    let src = "{ let 1; let x; let ; lex; let 4; }";
    let (xs, recoveries) = parsed!(Block::parse_cut(), src);
    let xs = xs.unwrap();
    assert_eq!(recoveries, 2);
    assert_eq!(xs[3..], [Stmt::Let(-1), Stmt::Let(4)]);
    let digit = "expected a digit; found unexpected token";
    assert_eq!(
        failures(src, &xs),
        [
            (13, format!("{digit} `x` at line 1, column 14"), "let x;"),
            (20, format!("{digit} `;` at line 1, column 21"), "let ;"),
        ]
    );
}

#[test]
fn a_peeked_synchronization_point_is_not_in_the_range() {
    let src = "let 1; let x y; let 3;";
    let (xs, _) = parsed!(Block::parse_peeked(), src);
    let xs = xs.unwrap();
    assert_eq!(xs.len(), 3);
    let f = failures(src, &xs);
    assert_eq!((f[0].0, f[0].2), (11, "let x y"));
}

#[test]
fn an_inner_recover_catches_first() {
    let src = "[ let 1; let x; ] [ let ! [ ]";
    let (xs, recoveries) = parsed!(Block::parse_nested(), src);
    let xs = xs.unwrap();
    assert_eq!(recoveries, 2);
    let Stmt::Block(inner) = &xs[0] else { panic!() };
    assert_eq!(failures(src, inner)[0].2, "let x;");
    assert_eq!(failures(src, &xs)[0].2, "[ let !");
    assert_eq!(xs[2], Stmt::Block(vec![]));
}

#[test]
fn a_body_in_place_and_an_argument_left_out() {
    let (n, _) = parsed!(Block::parse_INLINE(), "a;b;ab;a;");
    assert_eq!(n.unwrap(), 2);
}

#[test]
fn without_a_synchronization_point_the_body_s_failure_stands() {
    for (with, plain) in [("{ let 1; let x }", "{ let 1; let x }")] {
        let (a, _) = parsed!(Block::parse_block(), with);
        let (b, _) = parsed!(Block::parse_plain(), plain);
        let (a, b) = (a.unwrap_err(), b.unwrap_err());
        assert_eq!((a.0, a.1.lines().next()), (b.0, b.1.lines().next()));
        assert!(a.1.contains("`x`"), "{}", a.1);
    }
    let (e, _) = parsed!(Block::parse_cut(), "{ let 1; let x }");
    let e = e.unwrap_err();
    assert_eq!(e.0, 13, "{}", e.1);
    assert!(e.1.contains("expected a digit"), "{}", e.1);
}

#[test]
fn an_action_s_refusal_ends_the_parse() {
    let (e, _) = parsed!(Block::parse_refused(), "let 1; let x; let 10; let 2;");
    let e = e.unwrap_err();
    assert!(e.1.starts_with("too big"), "{}", e.1);
}

#[test]
fn the_lines_are_counted_over_many_failures() {
    let src: String = std::iter::once("{\n".to_string())
        .chain((0..50).map(|i| {
            format!(
                "let {};\n{}",
                if i % 3 == 0 { "y" } else { "7" },
                " ".repeat(i)
            )
        }))
        .chain(["}".to_string()])
        .collect();
    let (xs, _) = parsed!(Block::parse_block(), src.as_str());
    let xs = xs.unwrap();
    assert_eq!(xs.len(), 50);
    for (i, f) in failures(&src, &xs).iter().enumerate() {
        let at = format!("at line {}, column", 3 * i + 2);
        assert!(f.1.contains(&at), "{} is not {at}", f.1);
        assert_eq!(&src[f.0..f.0 + 1], "y");
    }
}

// -----------------------------------------------------------------------------
// What runs twice.
// -----------------------------------------------------------------------------

mod actions {
    use super::*;

    grammar! {
        grammar Counting {
            state usize;
            pub list -> Vec<i64> = xs:recover(item, ";", |_, _| -1)* -> { xs }
            item -> i64 = n:seen ";" -> { n }
            seen -> i64 = n:i64 -> { *_state.user() += 1; n }
        }
    }

    #[test]
    fn the_actions_of_a_failed_item_and_no_other() {
        let mut stream = ParseInput {
            input: LocatingSlice::new("1; 2 x; 3;"),
            state: ParseContext::<usize>::default(),
        };
        let xs = Counting::parse_list().parse_next(&mut stream).unwrap();
        assert_eq!(xs, [1, -1, 3]);
        assert_eq!(stream.state.user_state, 4);
    }
}

// -----------------------------------------------------------------------------
// Bytes.
// -----------------------------------------------------------------------------

mod bytes {
    use super::*;

    #[derive(Debug, PartialEq)]
    pub enum Name {
        Is(String),
        Broken(String, Range<usize>),
    }

    grammar! {
        grammar Bytes {
            input bytes;
            WS -> () = "" -> { () }
            pub names -> Vec<Name> = xs:recover(name, ";", |e, at| Name::Broken(e.render_excerpt(), at))* -> { xs }
            name -> Name = "n" => s:text(until(";" | "!")) ";" -> { Name::Is(s.to_string()) }
        }
    }

    fn names(src: &[u8]) -> Result<Vec<Name>, ParseError> {
        let mut input = ::winnow_grammar::rt::InputOf {
            input: LocatingSlice::new(src),
            state: ParseContext::<()>::default(),
        };
        Bytes::parse_names().parse_next(&mut input)
    }

    #[test]
    fn a_byte_grammar_does_the_same() {
        // What is skipped need not be UTF-8.
        let xs = names(b"na;\xff\n!;n!;nb;").unwrap();
        assert_eq!(xs[0], Name::Is("a".to_string()));
        assert_eq!(xs[3], Name::Is("b".to_string()));
        let Name::Broken(e, at) = &xs[1] else {
            panic!()
        };
        assert_eq!(*at, 3..7);
        assert!(e.starts_with("expected `n`"), "{e}");
        let Name::Broken(e, at) = &xs[2] else {
            panic!()
        };
        assert_eq!(*at, 7..10);
        assert!(
            e.contains("found unexpected token `!` at line 2, column 4"),
            "{e}"
        );
        // In what is read as text it ends the parse.
        let e = names(b"na;n\xff;nb;").unwrap_err();
        assert!(e.to_string().contains("invalid UTF-8 at byte 4"), "{e}");
    }
}

// -----------------------------------------------------------------------------
// A stream.
// -----------------------------------------------------------------------------

mod stream {
    use super::*;
    use std::future::Future;
    use std::ops::ControlFlow;
    use winnow_grammar::rt::Reading;
    use winnow_grammar::Positions;

    grammar! {
        grammar Lines {
            WS -> () = "" -> { () }
            #[stream(each)]
            pub file -> Vec<Stmt> = HEAD xs:fold(ITEM, Vec::new, |mut v: Vec<Stmt>, x: Stmt| { v.push(x); v }) eof -> { xs }
            HEAD -> () = ("#" until("\n") "\n")* -> { () }
            ITEM -> Stmt = x:recover(LINE, ";\n", broken) -> { x }
            LINE -> Stmt = "n" => v:dec<i64>(digit+) (":" => "k")? ";\n" -> { Stmt::Let(v) }
        }
    }

    /// Hands out so many bytes at a time.
    struct Trickle<'d>(&'d [u8], usize);

    impl std::io::Read for Trickle<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = self.1.min(buf.len()).min(self.0.len());
            buf[..n].copy_from_slice(&self.0[..n]);
            self.0 = &self.0[n..];
            Ok(n)
        }
    }

    fn input() -> String {
        let mut text = "# a list\n# of numbers\n".to_string();
        for i in 0..40 {
            text += ["n1;\n", "nx;\n", "n2:k;\n", "n3:x\ny;\n", "  q;\n"][i % 5];
            text += &"n77;\n".repeat(i % 7);
        }
        text
    }

    #[test]
    fn a_stream_makes_the_values_memory_does() {
        let text = input();
        for positions in [Positions::Lines, Positions::Offsets] {
            let cx = |mode| ParseContext::<()> {
                positions,
                ..context(mode)
            };
            for mode in MODES {
                let mut i = ParseInput {
                    input: LocatingSlice::new(text.as_str()),
                    state: cx(mode),
                };
                let want = Lines::parse_file().parse_next(&mut i).unwrap();
                let failed = failures(&text, &want);
                assert_eq!(failed.len(), 24);
                assert_eq!(i.state.recoveries, 24);
                let (place, column) = match positions {
                    Positions::Lines => ("line 4", 2),
                    Positions::Offsets => ("byte 27", 2),
                };
                assert_eq!(
                    failed[0].1,
                    format!(
                        "expected a digit; found unexpected token `x` at {place}, column {column}"
                    )
                );
                assert_eq!((failed[0].0, failed[0].2), (27, "nx;\n"));

                for (step, block) in [(1, 1), (2, 16), (3, 16), (7, 64), (1 << 20, 1 << 16)] {
                    let how = || Reading::new(block, 256);
                    let source = || Trickle(text.as_bytes(), step);
                    let mut c = cx(mode);
                    let got = Lines::parse_file_reader(source(), &mut c, how()).unwrap();
                    assert_eq!(got, want, "{mode:?}, {step} at a time");
                    assert_eq!(c.recoveries, 24);

                    // Each item once, made as often as it takes.
                    let mut seen = Vec::new();
                    let mut c = cx(mode);
                    let r = Lines::parse_file_reader_each(source(), &mut c, how(), |x| {
                        seen.push(x.clone());
                        ControlFlow::<()>::Continue(())
                    });
                    assert_eq!(r.unwrap(), ControlFlow::Continue(want.clone()));
                    assert_eq!(seen, want);

                    let mut seen = Vec::new();
                    let r = Lines::parse_file_reader_each_held(
                        source(),
                        &mut cx(mode),
                        how(),
                        |x, _| {
                            seen.push(x.clone());
                            ControlFlow::<()>::Continue(())
                        },
                    );
                    assert_eq!(r.unwrap(), ControlFlow::Continue(want.clone()));
                    assert_eq!(seen, want);
                }
                let got = Lines::parse_file_slice(text.as_bytes(), &mut cx(mode)).unwrap();
                assert_eq!(got, want, "{mode:?}, a slice");
            }
        }
    }

    #[test]
    fn a_context_used_for_a_stream_serves_the_next_parse() {
        let mut cx = context(Diagnose::Replay);
        Lines::parse_file_reader(Trickle(b"nx;\n", 1), &mut cx, Reading::new(16, 256)).unwrap();
        let mut i = ParseInput {
            input: LocatingSlice::new("n1;\nny;\n"),
            state: cx,
        };
        let xs = Lines::parse_file().parse_next(&mut i).unwrap();
        assert!(failures("n1;\nny;\n", &xs)[0]
            .1
            .contains("line 2, column 2"));
    }

    grammar! {
        // Items of one long line, and a field a stream drops the rest of.
        grammar Row {
            WS -> () = "" -> { () }
            #[stream(async)]
            pub row -> Vec<Stmt> = xs:fold(CELL, Vec::new, |mut v: Vec<Stmt>, x: Stmt| { v.push(x); v }) eof -> { xs }
            CELL -> Stmt = x:recover(NUM, ",", broken) -> { x }
            NUM -> Stmt = "n" v:dec<i64>(digit+) "," "\n"? -> { Stmt::Let(v) }
        }
    }

    #[test]
    fn a_line_longer_than_what_is_kept_is_shown_from_there() {
        let text = "n1,".repeat(300) + "nx,n2,\nn3,ny,";
        let mut i = ParseInput {
            input: LocatingSlice::new(text.as_str()),
            state: context(Diagnose::Replay),
        };
        let want = Row::parse_row().parse_next(&mut i).unwrap();
        let failed = failures(&text, &want);
        assert_eq!(failed.len(), 2);
        assert!(
            failed[0].1.contains("line 1, column 902"),
            "{}",
            failed[0].1
        );
        assert!(failed[1].1.contains("line 2, column 5"), "{}", failed[1].1);
        for (step, block) in [(1, 1), (3, 16), (1 << 20, 64)] {
            let mut cx = context(Diagnose::Replay);
            let r = Trickle(text.as_bytes(), step);
            let xs = Row::parse_row_reader(r, &mut cx, Reading::new(block, 64)).unwrap();
            assert_eq!(failures(&text, &xs), failed);
            // The beginning of the line is gone.
            let Stmt::Broken(Said(_, e), _) = &xs[300] else {
                panic!()
            };
            assert!(e.contains("| …"), "{e}");
        }
    }

    grammar! {
        // Beside an action that shelves, whose stream has another buffer.
        grammar Shelving {
            WS -> () = "" -> { () }
            #[stream(each)]
            pub file -> usize = n:fold(ITEM, || 0usize, |n: usize, _x: &str| n + 1) eof -> { n }
            ITEM -> &'a str = x:recover(WORD, "\n", |e, _| if e.offset == 5 { "bad" } else { "?" }) -> { x }
            WORD -> &'a str = "w" w:raw_ident "\n" -> { _state.shelve(format!("{w}{w}")).unwrap_or(w) }
        }
    }

    #[test]
    fn a_grammar_that_shelves_makes_them_too() {
        let text = "wab\nw!\nwc\n";
        let mut seen = Vec::new();
        let mut each = |x: &&str| {
            seen.push(x.to_string());
            ControlFlow::<()>::Continue(())
        };
        let mut cx = context(Diagnose::Replay);
        let r = Trickle(text.as_bytes(), 1);
        let n = Shelving::parse_file_reader_each(r, &mut cx, Reading::new(1, 64), &mut each);
        assert_eq!(n.unwrap(), ControlFlow::Continue(3));
        let n = Shelving::parse_file_slice_each(text.as_bytes(), &mut cx, &mut each);
        assert_eq!(n.unwrap(), ControlFlow::Continue(3));
        assert_eq!(seen, ["abab", "bad", "cc", "abab", "bad", "cc"]);
    }

    /// A source that is not ready before each read.
    struct Slowly<'d>(Trickle<'d>);

    impl winnow_grammar::rt::AsyncRefill for Slowly<'_> {
        async fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let mut waited = false;
            std::future::poll_fn(|_| {
                if std::mem::replace(&mut waited, true) {
                    std::task::Poll::Ready(())
                } else {
                    std::task::Poll::Pending
                }
            })
            .await;
            std::io::Read::read(&mut self.0, buf)
        }
    }

    #[test]
    fn an_async_reader_makes_them_too() {
        let text = "n1,nx,n2,\nny,n3,";
        let read = |step| {
            let mut cx = context(Diagnose::Replay);
            let r = Trickle(text.as_bytes(), step);
            Row::parse_row_reader(r, &mut cx, Reading::new(4, 64)).unwrap()
        };
        for step in [1, 3, 100] {
            let mut cx = context(Diagnose::Replay);
            let source = Slowly(Trickle(text.as_bytes(), step));
            let mut f = std::pin::pin!(Row::parse_row_reader_async(
                source,
                &mut cx,
                Reading::new(4, 64)
            ));
            let mut task = std::task::Context::from_waker(std::task::Waker::noop());
            let xs = loop {
                if let std::task::Poll::Ready(r) = f.as_mut().poll(&mut task) {
                    break r.unwrap();
                }
            };
            assert_eq!(failures(text, &xs), failures(text, &read(step)));
            assert_eq!(failures(text, &xs).len(), 2);
        }
    }

    grammar! {
        // The field before the item is dropped where it is long, line ends
        // and all, and the item lies behind what was dropped.
        grammar Dropping {
            WS -> () = "" -> { () }
            #[stream]
            pub file -> Vec<Stmt> = xs:fold(ITEM, Vec::new, |mut v: Vec<Stmt>, x: Stmt| { v.push(x); v }) eof -> { xs }
            ITEM -> Stmt = "k" => until("," ; keep: 4) "," x:recover(NUM, ";", broken) "\n" -> { x }
            NUM -> Stmt = "n" v:dec<i64>(digit+) ";" -> { Stmt::Let(v) }
        }
    }

    #[test]
    fn an_item_behind_dropped_bytes_is_placed_in_the_whole_input() {
        let long = "abcdefg\n".repeat(100);
        for field in [long.clone(), long + "xyz", "q".repeat(700), "q".to_string()] {
            let text = format!("k1,n1;\nk{field},nx;\nk1,n2;\nk{field},n4;\nk1,no;\n");
            let mut i = ParseInput {
                input: LocatingSlice::new(text.as_str()),
                state: context(Diagnose::Replay),
            };
            let want = Dropping::parse_file().parse_next(&mut i).unwrap();
            for (step, block) in [(1, 1), (5, 16), (1 << 20, 64)] {
                for mode in MODES {
                    let mut cx = context(mode);
                    let r = Trickle(text.as_bytes(), step);
                    let xs = Dropping::parse_file_reader(r, &mut cx, Reading::new(block, 64));
                    assert_eq!(failures(&text, &xs.unwrap()), failures(&text, &want));
                }
            }
        }
    }
}
