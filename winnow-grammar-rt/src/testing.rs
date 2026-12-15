use crate::{ParseContext, ParseInput};
use winnow::stream::LocatingSlice;
use winnow::Parser;

pub use crate::test_result::*;

/// Extension trait for winnow parsers to simplify testing.
///
/// This trait allows writing tests similar to `syn::parse::Parser::parse_str`.
/// It handles the creation of `ParseInput` and conversion of results into `TestResult`.
/// This default trait implementation is fixed to the default state `S = ()`.
pub trait WinnowTestExt<'a, O> {
    fn parse_test(&mut self, input: &'a str) -> TestResult<O, String, ParseContext<()>>;
}

// This implementation is specifically for parsers that operate with the default empty state `()`.
// This covers the vast majority of use cases and allows the compiler to infer the state type
// without requiring explicit `::<()>` annotations (the "turbofish") at the call site.
impl<'a, P, O> WinnowTestExt<'a, O> for P
where
    P: Parser<ParseInput<'a, ()>, O, crate::ParseError>,
    O: std::fmt::Debug,
{
    fn parse_test(&mut self, input: &'a str) -> TestResult<O, String, ParseContext<()>> {
        // The default context: the fast pass, and on failure the replay
        // (ADR 17). Every test that checks a message checks the replay.
        let state = ParseContext::<()>::default();
        let mut stream = ParseInput {
            input: LocatingSlice::new(input),
            state,
        };

        // With position: `parse_next` yields the bare error, the source is
        // available here - so it is factored in, so that tests can check for
        // `at line 1, column 8`.
        let result = self.parse_next(&mut stream).map_err(|e| e.render(input));

        let final_context = stream.state;

        TestResult::new(result)
            .with_source(input)
            .with_state(final_context)
    }
}

/// [`WinnowTestExt`] for a grammar that declares a `state` - ADR 20.
///
/// The trait above is fixed to `ParseContext<()>` on purpose, so that the
/// common test needs no turbofish; a grammar with a state of its own cannot
/// use it. This one is blanket over every state and takes it as an argument,
/// which is also what determines the type - so neither call is ambiguous and
/// both live side by side.
///
/// ```
/// use winnow_grammar::grammar;
/// use winnow_grammar::testing::WinnowTestExtWith;
///
/// #[derive(Clone, Debug, Default)]
/// struct Seen(usize);
///
/// grammar! {
///     grammar Counting {
///         state Seen;
///         pub word -> usize = w:alpha1 -> { _state.user().0 += w.len(); _state.user().0 }
///     }
/// }
///
/// fn main() {
///     Counting::parse_word()
///         .parse_test_in(Seen::default(), "hello")
///         .assert_success_is(5);
/// }
/// ```
pub trait WinnowTestExtWith<'a, O, S> {
    /// Parse `input` with `state` as the grammar's user state.
    fn parse_test_in(&mut self, state: S, input: &'a str)
        -> TestResult<O, String, ParseContext<S>>;
}

impl<'a, P, O, S> WinnowTestExtWith<'a, O, S> for P
where
    P: Parser<ParseInput<'a, S>, O, crate::ParseError>,
    S: Clone + std::fmt::Debug,
    O: std::fmt::Debug,
{
    fn parse_test_in(
        &mut self,
        state: S,
        input: &'a str,
    ) -> TestResult<O, String, ParseContext<S>> {
        let mut stream = ParseInput {
            input: LocatingSlice::new(input),
            state: ParseContext::with_state(state),
        };

        let result = self.parse_next(&mut stream).map_err(|e| e.render(input));
        let final_context = stream.state;

        TestResult::new(result)
            .with_source(input)
            .with_state(final_context)
    }
}
