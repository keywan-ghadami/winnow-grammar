//! `fold(pattern, init, step)` — a repetition that threads an accumulator
//! instead of collecting into a `Vec`.

use winnow_grammar::grammar;
use winnow_grammar::testing::WinnowTestExt;

grammar! {
    grammar Sum {
        // Sum the numbers without ever building a Vec of them.
        pub total -> i64 = t:fold(i64, || 0i64, |acc: i64, n: i64| acc + n) -> { t }
    }
}

#[test]
fn folds_a_sequence() {
    Sum::parse_total()
        .parse_test("1 2 3 4")
        .assert_success_with(|sum, _| assert_eq!(*sum, 10));
}

#[test]
fn empty_input_yields_the_initial_accumulator() {
    // A fold is a zero-or-more repetition, so it succeeds on empty input.
    Sum::parse_total()
        .parse_test("")
        .assert_success_with(|sum, _| assert_eq!(*sum, 0));
}

grammar! {
    grammar Records {
        // A line-oriented format: "name=value" per line, folded into a count
        // and a running total — the shape a large data file needs.
        pub summary -> (usize, i64) =
            s:fold(record, || (0usize, 0i64), |acc: (usize, i64), r: i64| (acc.0 + 1, acc.1 + r))
            -> { s }

        rule record -> i64 = ident "=" v:i64 -> { v }
    }
}

#[test]
fn folds_structured_records() {
    Records::parse_summary()
        .parse_test("a=1 b=2 c=39")
        .assert_success_with(|&(count, total), _| {
            assert_eq!(count, 3);
            assert_eq!(total, 42);
        });
}

#[test]
fn folds_a_large_input_in_constant_space() {
    // The point of the feature: 200_000 records must not materialise as a
    // collection. This asserts the result, not the memory — but it does run the
    // path at a size where collecting would be the dominant cost.
    let input = (0..200_000)
        .map(|i| format!("r{i}={}", i % 7))
        .collect::<Vec<_>>()
        .join(" ");

    let expected: i64 = (0..200_000i64).map(|i| i % 7).sum();

    Records::parse_summary()
        .parse_test(&input)
        .assert_success_with(|&(count, total), _| {
            assert_eq!(count, 200_000);
            assert_eq!(total, expected);
        });
}

grammar! {
    grammar EmptyItems {
        // Items that may match the empty input: the fold keeps its
        // zero-progress guard for them and stops where they stop consuming,
        // instead of spinning on the empty match for ever.
        pub MAYBES -> usize = n:fold(MAYBE, || 0usize, |acc: usize, _m: ()| acc + 1) -> { n }
        pub OPTIONALS -> usize = n:fold("a"?, || 0usize, |acc: usize, _m: Option<&'a str>| acc + 1) -> { n }
        pub SEPARATED -> usize = n:fold(MAYBE, || 0usize, |acc: usize, _m: ()| acc + 1, sep = ",") -> { n }
        rule MAYBE -> () = "a"? -> { () }
    }
}

#[test]
fn a_fold_over_items_that_may_match_empty_ends() {
    EmptyItems::parse_MAYBES()
        .parse_test("aa")
        .assert_success_with(|n, _| assert_eq!(*n, 2));
    EmptyItems::parse_OPTIONALS()
        .parse_test("aaa")
        .assert_success_with(|n, _| assert_eq!(*n, 3));
    EmptyItems::parse_SEPARATED()
        .parse_test("a,a")
        .assert_success_with(|n, _| assert_eq!(*n, 2));
}

grammar! {
    grammar TemplateItems {
        // A parser parameter named like a rule that always consumes: in the
        // template's body `item` stands for the argument, here `"a"?`, not
        // for the rule `item`, so the fold keeps its guard. Without it the
        // fold spins on the empty match after the second "a".
        pub WRAPPED -> usize = n:fold(wrap<Option<&'a str>>(item = "a"?), || 0usize, |acc: usize, _m: Option<&'a str>| acc + 1) -> { n }
        rule wrap<T>(item) -> T = v:item -> { v }
        rule item -> &'a str = s:"x" -> { s }
    }
}

#[test]
fn a_fold_over_a_template_whose_parameter_is_named_like_a_rule_ends() {
    TemplateItems::parse_WRAPPED()
        .parse_test("aa")
        .assert_success_with(|n, _| assert_eq!(*n, 2));
}
