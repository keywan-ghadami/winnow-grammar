#[test]
fn ui() {
    let t = trybuild::TestCases::new();
    t.pass("tests/ui/advanced_tests.rs");
    t.compile_fail("tests/ui/ambiguity.rs");
    t.compile_fail("tests/ui/recursion.rs");
    t.compile_fail("tests/ui/ws_cycle.rs");
    t.compile_fail("tests/ui/bounds.rs");
    t.compile_fail("tests/ui/frames.rs");
    t.compile_fail("tests/ui/intern_arity.rs");
    t.compile_fail("tests/ui/state.rs");
    t.compile_fail("tests/ui/attrs.rs");
    t.compile_fail("tests/ui/input.rs");
    t.compile_fail("tests/ui/values.rs");
    t.compile_fail("tests/ui/reader.rs");
    t.compile_fail("tests/ui/stream.rs");
    t.compile_fail("tests/ui/peek_binding.rs");
    t.compile_fail("tests/ui/visibility.rs");
    t.compile_fail("tests/ui/fold_args.rs");
    t.compile_fail("tests/ui/emit.rs");
    t.compile_fail("tests/ui/until_keep.rs");
}
