use winnow_grammar::grammar;
use winnow_grammar::testing::WinnowTestExt;

grammar! {
    grammar RecoverTest {
        rule item -> i32 = i:i32 ";" -> { i }

        pub rule list -> Vec<Option<i32>> =
            items:recover(item, ";")* -> { items }
    }
}

#[test]
fn test_recovery() {
    RecoverTest::parse_list()
        .parse_test("1; 2; bad; 3;")
        .assert_success_is(vec![Some(1), Some(2), None, Some(3)]);
}

// -----------------------------------------------------------------------------
// What a recovery swallowed.
//
// `recover(rule, sync)` used to discard the failure entirely: the parse
// carried on and nothing said what had been wrong. The count is now kept in
// both passes, and the error itself wherever the diagnosing engine is the one
// running.
// -----------------------------------------------------------------------------

mod recovered {
    use winnow::stream::LocatingSlice;
    use winnow::Parser;
    use winnow_grammar::{grammar, Diagnose, ParseContext, ParseInput};

    grammar! {
        grammar Items {
            WS -> () = "" -> { () }
            // The separator belongs to the item, so that recovering to it
            // consumes it exactly once.
            rule item -> u32 = v:u32 ";" -> { v }
            pub list -> usize = xs:recover(item, ";")* -> {
                xs.iter().filter(|x| x.is_some()).count()
            }
        }
    }

    fn run(mode: Diagnose, input: &str) -> (usize, ParseContext<()>) {
        let mut stream = ParseInput {
            input: LocatingSlice::new(input),
            state: ParseContext::<()> {
                diagnose: mode,
                ..Default::default()
            },
        };
        let n = Items::parse_list().parse_next(&mut stream).unwrap();
        (n, stream.state)
    }

    #[test]
    fn a_clean_parse_recovers_nothing() {
        let (n, ctx) = run(Diagnose::Replay, "1;2;3;");
        assert_eq!(n, 3);
        assert_eq!(ctx.recoveries, 0);
        assert!(ctx.recovered.is_empty());
    }

    #[test]
    fn the_count_survives_the_fast_pass() {
        // The default mode: a parse that recovers still *succeeds*, so only
        // the fast pass runs and there is no error object to keep. The count
        // is what tells the caller to look closer.
        let (n, ctx) = run(Diagnose::Replay, "1;x;3;y;");
        assert_eq!(n, 2, "two items parsed, two skipped");
        assert_eq!(ctx.recoveries, 2);
        assert!(
            ctx.recovered.is_empty(),
            "the fast pass has no error to record"
        );
    }

    #[test]
    fn diagnosing_says_what_was_wrong_and_where() {
        let (n, ctx) = run(Diagnose::Eager, "1;x;3;y;");
        assert_eq!(n, 2);
        assert_eq!(ctx.recoveries, 2);
        assert_eq!(ctx.recovered.len(), 2, "one error per recovery");

        let first = ctx.recovered[0].render("1;x;3;y;");
        assert!(
            first.contains("integer literal"),
            "the error is the item's own: {first}"
        );
        // The two are at different places, and in the order they happened.
        assert!(ctx.recovered[0].offset < ctx.recovered[1].offset);
    }

    #[test]
    fn a_reused_context_does_not_accumulate_recoveries() {
        // `begin_parse` owns these, like the rest of the engine's workspace.
        let (_, ctx) = run(Diagnose::Eager, "1;x;");
        assert_eq!(ctx.recoveries, 1);
        let (_, ctx2) = run(Diagnose::Eager, "1;x;");
        assert_eq!(ctx2.recoveries, 1, "not two");
    }
}

// -----------------------------------------------------------------------------
// A cut inside the recovered rule commits within it (Nikaia #1216).
// -----------------------------------------------------------------------------

mod cut_inside {
    use winnow::stream::LocatingSlice;
    use winnow::Parser;
    use winnow_grammar::{grammar, Diagnose, ParseContext, ParseError, ParseInput};

    grammar! {
        grammar Block {
            pub block -> Vec<Option<i64>> = "{" => xs:recover(stmt, ";")* "}" -> { xs }
            stmt -> i64 =
                "let" => n:NUM ";" -> { n }
              | "l" raw_ident ";" -> { -1 }
            NUM -> i64 = n:dec<i64>(digit+) -> { n }

            pub nested -> Vec<Option<Vec<Option<i64>>>> = xs:recover(group, "!")* -> { xs }
            group -> Vec<Option<i64>> = "[" => xs:recover(stmt, ";")* "]" -> { xs }

            pub refused -> Vec<Option<i64>> = xs:recover(small, ";")* -> { xs }
            small -> i64 = "let" => n:NUM ";" -> {
                if n > 9 {
                    return Err(::winnow::error::ErrMode::Cut(
                        <__WgEr as ::winnow_grammar::error::Diagnostics>::external(input, "too big"),
                    ));
                }
                n
            }
        }
    }

    grammar! {
        // As `Block::refused`, with the `recover` in a rule with parameters.
        grammar Template {
            pub file -> Vec<Option<i64>> = xs:skipping(item=small) -> { xs }
            skipping(item) -> Vec<Option<i64>> = xs:recover(item, ";")* -> { xs }
            small -> i64 = "let" => n:NUM ";" -> {
                if n > 9 {
                    return Err(::winnow::error::ErrMode::Cut(
                        <__WgEr as ::winnow_grammar::error::Diagnostics>::external(input, "too big"),
                    ));
                }
                n
            }
            NUM -> i64 = n:dec<i64>(digit+) -> { n }
        }
    }

    #[test]
    fn a_recover_in_a_rule_with_parameters_tells_them_apart() {
        for mode in [Diagnose::Replay, Diagnose::Eager] {
            let parse = |src| {
                let mut stream = ParseInput {
                    input: LocatingSlice::new(src),
                    state: ParseContext::<()> {
                        diagnose: mode,
                        ..Default::default()
                    },
                };
                Template::parse_file().parse_next(&mut stream)
            };
            assert_eq!(
                parse("let 1; let x; let 2;").unwrap(),
                vec![Some(1), None, Some(2)]
            );
            let e = parse("let x; let 10; let 2;").unwrap_err();
            assert!(e.to_string().contains("too big"), "{e}");
        }
    }

    fn block(
        mode: Diagnose,
        src: &str,
    ) -> (Result<Vec<Option<i64>>, ParseError>, ParseContext<()>) {
        let mut stream = ParseInput {
            input: LocatingSlice::new(src),
            state: ParseContext::<()> {
                diagnose: mode,
                ..Default::default()
            },
        };
        let r = Block::parse_block().parse_next(&mut stream);
        (r, stream.state)
    }

    #[test]
    fn a_committed_failure_is_recovered_from() {
        for mode in [Diagnose::Replay, Diagnose::Eager] {
            let (r, ctx) = block(mode, "{ let 1; let x; let 3; let ; }");
            // The second alternative would match `let x;`: the cut holds
            // within the rule.
            assert_eq!(r.unwrap(), vec![Some(1), None, Some(3), None]);
            assert_eq!(ctx.recoveries, 2);
            assert!(ctx.cut_stash.len() <= 1, "the body's cuts are closed");
        }
    }

    #[test]
    fn the_report_is_the_failure_behind_the_cut() {
        let src = "{ let 1; let x; let 3; }";
        let (_, ctx) = block(Diagnose::Eager, src);
        let e = ctx.recovered[0].render(src);
        assert!(e.contains("expected a digit"), "{e}");
        assert!(e.contains("column 14"), "{e}");
    }

    #[test]
    fn a_cut_failure_that_finds_no_sync_fails() {
        // The body's failure is the message, not the `;` nobody found.
        let (r, _) = block(Diagnose::Replay, "{ let 1; let x }");
        let e = r.unwrap_err().to_string();
        assert!(
            e.contains("expected a digit; found unexpected token `x`"),
            "{e}"
        );
    }

    #[test]
    fn an_inner_recover_catches_first() {
        let src = "[ let 1; let x; ] [ let ! [ ]";
        let mut stream = ParseInput {
            input: LocatingSlice::new(src),
            state: ParseContext::<()>::default(),
        };
        let r = Block::parse_nested().parse_next(&mut stream).unwrap();
        assert_eq!(r, vec![Some(vec![Some(1), None]), None, Some(vec![])]);
    }

    #[test]
    fn an_actions_own_cut_ends_the_parse() {
        let src = "let 1; let x; let 10; let 2;";
        for mode in [Diagnose::Replay, Diagnose::Eager] {
            let mut stream = ParseInput {
                input: LocatingSlice::new(src),
                state: ParseContext::<()> {
                    diagnose: mode,
                    ..Default::default()
                },
            };
            let e = Block::parse_refused().parse_next(&mut stream).unwrap_err();
            assert!(e.to_string().contains("too big"), "{e}");
        }
    }
}

mod cut_inside_bytes {
    use winnow::stream::LocatingSlice;
    use winnow::Parser;
    use winnow_grammar::{grammar, ParseContext, ParseError};

    grammar! {
        grammar Bytes {
            input bytes;
            WS -> () = "" -> { () }
            pub names -> Vec<Option<String>> = xs:recover(name, ";")* -> { xs }
            name -> String = "n" => s:text(until(";")) ";" -> { s.to_string() }
        }
    }

    fn names(src: &[u8]) -> Result<Vec<Option<String>>, ParseError> {
        let mut input = ::winnow_grammar::rt::InputOf {
            input: LocatingSlice::new(src),
            state: ParseContext::<()>::default(),
        };
        Bytes::parse_names().parse_next(&mut input)
    }

    #[test]
    fn a_byte_that_is_not_utf8_ends_the_parse() {
        let ok = names(b"na;x;nb;").unwrap();
        assert_eq!(ok, vec![Some("a".to_string()), None, Some("b".to_string())]);
        let e = names(b"na;n\xff;nb;").unwrap_err();
        assert!(e.to_string().contains("invalid UTF-8 at byte 4"), "{e}");
    }
}

mod cut_inside_a_stream_of_bytes {
    use winnow_grammar::rt::Reading;
    use winnow_grammar::{grammar, Diagnose, ParseContext};

    grammar! {
        grammar Bytes {
            input bytes;
            WS -> () = "" -> { () }
            #[stream]
            pub names -> Vec<Option<String>> = xs:fold(ITEM, Vec::new, |mut v: Vec<Option<String>>, x: Option<String>| { v.push(x); v }) eof -> { xs }
            ITEM -> Option<String> = x:recover(NAME, "\n") -> { x }
            NAME -> String = "n" => s:text(until(";")) ";" "\n" -> { s.to_string() }
        }
    }

    /// Hands out one byte at a time, so that every item is tried anew at
    /// ends that are not the input's.
    struct Trickle<'d>(&'d [u8]);

    impl std::io::Read for Trickle<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = 1.min(buf.len()).min(self.0.len());
            buf[..n].copy_from_slice(&self.0[..n]);
            self.0 = &self.0[n..];
            Ok(n)
        }
    }

    #[test]
    fn a_byte_that_is_not_utf8_ends_the_stream() {
        for diagnose in [Diagnose::Replay, Diagnose::ReplayInPlace, Diagnose::Eager] {
            let names = |src: &[u8]| {
                let mut cx = ParseContext::<()> {
                    diagnose,
                    ..Default::default()
                };
                Bytes::parse_names_reader(Trickle(src), &mut cx, Reading::new(16, 256))
            };
            let some = |s: &str| Some(s.to_string());
            assert_eq!(
                names(b"na;\nnb;x\nq\nnc;\n").unwrap(),
                vec![some("a"), None, None, some("c")]
            );
            let e = names(b"na;\nnb;x\nn\xff;\nnc;\n").unwrap_err();
            assert!(e.to_string().contains("invalid UTF-8"), "{e}");
        }
    }
}

mod cut_inside_a_stream {
    use winnow::stream::LocatingSlice;
    use winnow::Parser;
    use winnow_grammar::error::Diagnostics;
    use winnow_grammar::rt::Reading;
    use winnow_grammar::{grammar, Diagnose, ParseContext, ParseInput};

    grammar! {
        grammar Lines {
            WS -> () = "" -> { () }
            #[stream]
            pub file -> Vec<Option<u32>> = xs:fold(ITEM, Vec::new, |mut v: Vec<Option<u32>>, x: Option<u32>| { v.push(x); v }) eof -> { xs }
            ITEM -> Option<u32> = x:recover(LINE, "\n") -> { x }
            LINE -> u32 = "n" => v:dec<u32>(digit+) (":" => "k")? "\n" -> {
                if v == 13 {
                    return Err(::winnow_grammar::winnow::error::ErrMode::Cut(
                        <__WgEr as Diagnostics>::refusal(input, "not 13"),
                    ));
                }
                v
            }
        }
    }

    struct Trickle<'d>(&'d [u8], usize);

    impl std::io::Read for Trickle<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = self.1.min(buf.len()).min(self.0.len());
            buf[..n].copy_from_slice(&self.0[..n]);
            self.0 = &self.0[n..];
            Ok(n)
        }
    }

    fn context(diagnose: Diagnose) -> ParseContext<()> {
        ParseContext::<()> {
            diagnose,
            ..Default::default()
        }
    }

    /// What a parse says: its value, or its error's place and message, and
    /// what it recovered from.
    type Said = (
        Result<Vec<Option<u32>>, (usize, String)>,
        usize,
        Vec<(usize, String)>,
    );

    fn said(
        r: Result<Vec<Option<u32>>, winnow_grammar::ParseError>,
        cx: &ParseContext<()>,
    ) -> Said {
        (
            r.map_err(|e| (e.offset, e.headline())),
            cx.recoveries,
            cx.recovered
                .iter()
                .map(|e| (e.offset, e.headline()))
                .collect(),
        )
    }

    #[test]
    fn a_stream_recovers_from_a_cut_as_memory_does() {
        for (text, want) in [
            // Broken at the cut, at a nested cut, before any, and a number
            // that is none.
            (
                "n1\nnx\nn2:k\nn3:x\nq\nn99999999999\nn4\n",
                Some(vec![Some(1), None, Some(2), None, None, None, Some(4)]),
            ),
            // The action's own cut ends the parse, after one was recovered.
            ("n1\nnx\nn13\nn2\n", None),
        ] {
            for mode in [Diagnose::Replay, Diagnose::ReplayInPlace, Diagnose::Eager] {
                let mut i = ParseInput {
                    input: LocatingSlice::new(text),
                    state: context(mode),
                };
                let r = Lines::parse_file().parse_next(&mut i);
                let mem = said(r, &i.state);
                match &want {
                    Some(w) => assert_eq!(mem.0.as_ref(), Ok(w), "{mode:?}"),
                    None => assert_eq!(mem.0, Err((10, "not 13".to_string())), "{mode:?}"),
                }
                for step in [1, 2, 3, 1 << 20] {
                    let mut cx = context(mode);
                    let r = Lines::parse_file_reader(
                        Trickle(text.as_bytes(), step),
                        &mut cx,
                        Reading::new(16, 256),
                    );
                    let got = said(r, &cx);
                    assert_eq!(got.0, mem.0, "{mode:?} step {step}");
                    if want.is_some() {
                        assert_eq!(got, mem, "{mode:?} step {step}");
                    }
                }
            }
        }
    }
}
