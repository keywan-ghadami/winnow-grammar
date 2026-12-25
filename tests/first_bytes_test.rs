//! The first-byte guard on calls with values, rules with parameters, and
//! elements that match nothing (`empty`, a `here`): an alternative that
//! cannot begin with the next byte is not entered, and one that can - or
//! that may match nothing - still parses.
//!
//! What is counted is how often a guard `if(…)` at an alternative's start
//! runs: it runs only where the alternative was entered.

use std::cell::Cell;
use winnow_grammar::grammar;
use winnow_grammar::testing::WinnowTestExt;

thread_local! {
    static ENTERED: Cell<usize> = const { Cell::new(0) };
}

/// Notes that an alternative was entered; always true.
fn enter() -> bool {
    ENTERED.with(|c| c.set(c.get() + 1));
    true
}

/// How often `enter` ran since the last call.
fn entered() -> usize {
    ENTERED.with(|c| c.replace(0))
}

grammar! {
    grammar Values {
        // The probe of Nikaia #3232: a call with an argument, of a rule with a
        // parameter.
        pub probe -> i64 = b:BrP(n = 7) -> { b } | "a" -> { 0 }
        BrP(n: i64) -> i64 = if(enter()) "[" -> { n }

        // A rule with a parameter and two alternatives, the parameter in a
        // guard of one of them. The count is taken at the call: `Val`'s own
        // alternatives have guards of their own.
        pub item -> i64 = if(enter()) v:Val(lim = 2) -> { v } | w:ident -> { let _ = w; -1 }
        Val(lim: i64) -> i64 =
            if(lim > 0) "(" n:i64 ")" -> { n + lim }
          | "#" -> { lim }
    }
}

#[test]
fn a_call_with_values_is_not_entered_at_a_byte_it_cannot_begin_with() {
    entered();
    Values::parse_probe().parse_test("a").assert_success_is(0);
    assert_eq!(entered(), 0, "`BrP` was entered at `a`");
    Values::parse_probe().parse_test("[").assert_success_is(7);
    assert_eq!(entered(), 1);
}

#[test]
fn a_rule_with_parameters_begins_with_its_own_patterns() {
    entered();
    Values::parse_item().parse_test("x").assert_success_is(-1);
    assert_eq!(entered(), 0, "`Val` was entered at `x`");
    Values::parse_item().parse_test("(3)").assert_success_is(5);
    Values::parse_item().parse_test("#").assert_success_is(2);
    assert_eq!(entered(), 2);
}

grammar! {
    grammar Here {
        // Nikaia's `here`: a syntactic rule that matches nothing and gives
        // the position, called first.
        pub top -> (usize, char) =
            a:here if(enter()) "[" -> { (a, '[') }
          | a:here "x" -> { (a, 'x') }
          | empty if(enter()) "{" -> { (0, '{') }
          | "y" -> { (0, 'y') }
        here -> usize = empty @ at -> { at.start }
    }
}

#[test]
fn what_matches_nothing_leaves_the_choice_to_what_follows() {
    entered();
    Here::parse_top()
        .parse_test("  x")
        .assert_success_is((2, 'x'));
    Here::parse_top()
        .parse_test("y")
        .assert_success_is((0, 'y'));
    assert_eq!(
        entered(),
        0,
        "an alternative led by `here` or `empty` was entered"
    );
    Here::parse_top()
        .parse_test(" [")
        .assert_success_is((1, '['));
    Here::parse_top()
        .parse_test("{")
        .assert_success_is((0, '{'));
    assert_eq!(entered(), 2);
}

grammar! {
    grammar LexicalHere {
        // As Nikaia writes its YAML grammar: no whitespace, lexical rules,
        // and the syntactic `here` called first in them. Its skip is of the
        // grammar's own `WS`, which consumes nothing.
        rule WS = "" -> { }
        pub TOP -> (usize, char) =
            a:here if(enter()) "[" -> { (a, '[') }
          | a:here "x" -> { (a, 'x') }
        here -> usize = empty @ at -> { at.start }
    }
}

#[test]
fn a_syntactic_here_in_a_lexical_rule_is_passed_over() {
    entered();
    LexicalHere::parse_TOP()
        .parse_test("x")
        .assert_success_is((0, 'x'));
    assert_eq!(entered(), 0, "`a:here \"[\"` was entered at `x`");
    LexicalHere::parse_TOP()
        .parse_test("[")
        .assert_success_is((0, '['));
    assert_eq!(entered(), 1);
    LexicalHere::parse_TOP().parse_test(" x").assert_failure();
}

grammar! {
    grammar Bound {
        // A repetition whose count is a parameter may match nothing: with
        // `n = 0`, `Run` matches the empty input and `Then` begins at `b`.
        pub run(n: usize) -> usize = c:Run(n = n) -> { c } | "q" -> { 99 }
        Run(n: usize) -> usize = "a"{n} -> { n }
        pub then(n: usize) -> usize = c:Then(n = n) -> { c } | "q" -> { 99 }
        Then(n: usize) -> usize = "a"{n} "b" -> { n }
    }
}

#[test]
fn a_repetition_counted_by_a_parameter_may_match_nothing() {
    Bound::parse_run(0).parse_test("").assert_success_is(0);
    Bound::parse_run(2).parse_test("aa").assert_success_is(2);
    Bound::parse_run(2).parse_test("q").assert_success_is(99);
    Bound::parse_then(0).parse_test("b").assert_success_is(0);
    Bound::parse_then(1).parse_test("ab").assert_success_is(1);
    Bound::parse_then(1).parse_test("q").assert_success_is(99);
}

grammar! {
    grammar Captures {
        // The probe of Nikaia #3192: yaml's `Tag` is `s:text(TagForm)`, and
        // the alternative it leads was entered before every node.
        pub props -> String =
            if(enter()) t:text(TAG) -> { t.to_string() }
          | if(enter()) a:intern(text(ANCHOR)) -> { let _ = a; "&".to_string() }
          | if(enter()) n:dec<u32>(digit1) -> { n.to_string() }
          | if(enter()) p:text(pair) -> { p.to_string() }
          | w:ident -> { let _ = w; "ident".to_string() }
        TAG = "!" ident?
        ANCHOR = "&" ident
        // Syntactic: the skip before it comes first, and between its tokens.
        pair = "(" ident ")"
    }
}

#[test]
fn a_capture_is_not_entered_at_a_byte_its_pattern_cannot_begin_with() {
    entered();
    Captures::parse_props()
        .parse_test("  key")
        .assert_success_is("ident".to_string());
    assert_eq!(entered(), 0, "an alternative led by a capture was entered");
    Captures::parse_props()
        .parse_test(" !t")
        .assert_success_is("!t".to_string());
    assert_eq!(
        entered(),
        1,
        "only the alternative that matched was entered"
    );
    Captures::parse_props()
        .parse_test("&a")
        .assert_success_is("&".to_string());
    assert_eq!(
        entered(),
        1,
        "only the alternative that matched was entered"
    );
    Captures::parse_props()
        .parse_test(" 42")
        .assert_success_is("42".to_string());
    assert_eq!(
        entered(),
        1,
        "only the alternative that matched was entered"
    );
    Captures::parse_props()
        .parse_test(" ( x )")
        .assert_success_is("( x )".to_string());
    assert_eq!(
        entered(),
        1,
        "only the alternative that matched was entered"
    );
}

grammar! {
    grammar Lookahead {
        // The probe of Nikaia #4572: what follows the `peek` says nothing of
        // its first byte.
        pub LINE -> String =
            peek("#C") if(enter()) h:until("\n" | eof) => NL -> { h.to_string() }
          | "#" until("\n" | eof) NL -> { "meta".to_string() }
          | w:text(ident) NL -> { w.to_string() }
        NL = ("\n" | eof) -> { }
        // Entered at `a` through the first alternative of the group.
        pub EITHER -> char =
            if(enter()) ("a" | peek("b")) c:any -> { c }
          | "c" -> { '-' }
    }
}

#[test]
fn a_lookahead_is_not_entered_at_a_byte_it_cannot_match() {
    // The guard `if(…)` stands after the `peek`, so it counts only where the
    // `peek` matched; before it, in `EITHER`, it counts every entry.
    entered();
    let line = |text: &str, want: &str| {
        Lookahead::parse_LINE()
            .parse_test(text)
            .assert_success_is(want.to_string());
    };
    line("#CHROM\n", "#CHROM");
    line("#C", "#C");
    assert_eq!(entered(), 2);
    line("#x\n", "meta");
    line("abc\n", "abc");
    Lookahead::parse_LINE().parse_test("").assert_failure();
    assert_eq!(entered(), 0);

    Lookahead::parse_EITHER()
        .parse_test("c")
        .assert_success_is('-');
    assert_eq!(entered(), 0, "the group was entered at `c`");
    Lookahead::parse_EITHER()
        .parse_test("ax")
        .assert_success_is('x');
    Lookahead::parse_EITHER()
        .parse_test("b")
        .assert_success_is('b');
    assert_eq!(entered(), 2);
}

grammar! {
    grammar LookaheadStream {
        input bytes;
        rule WS = "" -> { }
        #[stream]
        pub file -> usize = n:fold(LINE, || 0usize, |n: usize, k: usize| n * 10 + k) eof -> { n }
        LINE -> usize =
            peek(b"#C") until("\n") "\n" -> { 1 }
          | b"##" until("\n") "\n" -> { 2 }
          | until("\n") "\n" -> { 3 }
    }
}

#[test]
fn a_guarded_lookahead_reads_on_at_the_end_of_a_window() {
    // The window may end before the byte the guard asks for, or between it
    // and the next one, however the input arrives.
    struct Trickle<'d>(&'d [u8], usize);
    impl std::io::Read for Trickle<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = self.1.min(buf.len()).min(self.0.len());
            buf[..n].copy_from_slice(&self.0[..n]);
            self.0 = &self.0[n..];
            Ok(n)
        }
    }
    let text = b"##meta\n#CHROM\nabc\n#x\n#C\n##\n";
    for step in 1..=text.len() {
        let n = LookaheadStream::parse_file_reader(
            Trickle(text, step),
            &mut winnow_grammar::ParseContext::<()>::default(),
            winnow_grammar::rt::Reading::new(16, 256),
        )
        .unwrap();
        assert_eq!(n, 213312, "step {step}");
    }
}
