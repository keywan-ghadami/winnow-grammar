// Generated from the grammar `Json` by winnow-grammar in Nikaia (`nikaia run -- rust FILE`).
// Do not edit: change the grammar and generate again.

#[allow(non_snake_case, non_camel_case_types, unused, clippy::all)]
pub mod Json {
    use super::*;
    use winnow::stream::Stream as _;

    /// `value` as a `winnow` parser; whitespace after it is skipped.
    pub fn parse_value<'a>() -> impl winnow::Parser<&'a str, Value, winnow::error::ErrMode<winnow::error::ContextError>> {
        |input: &mut &'a str| -> __rt::R<Value> {
            __rt::start(input);
            let v = value(input)?;
            __ws(input)?;
            Ok(v)
        }
    }

    /// `value` over the whole of `text`; a failure is the rendered message.
    pub fn parse_value_text<'a>(text: &'a str) -> Result<Value, String> {
        __rt::run(text, value, __ws)
    }

    /// What a syntactic rule skips before each of its elements.
    fn __ws<'a>(input: &mut &'a str) -> __rt::R<()> {
        __rt::quiet(input, |input: &mut &'a str| WS(input).map(|_| ()))
    }

    fn WS<'a>(input: &mut &'a str) -> __rt::R<()> {
        (|input: &mut &'a str| -> __rt::R<()> { __rt::rep(input, 0, None, |input: &mut &'a str| -> __rt::R<_> { __rt::or(input, |input: &mut &'a str| -> __rt::R<()> { __rt::run_of(input, 1, "multispace1", |c: char| c == ' ' || c == '\t' || c == '\r' || c == '\n').map(|_| ()) }, |input: &mut &'a str| -> __rt::R<()> { COMMENT(input).map(|_| ()) }) })?; let _ = {  }; Ok(()) })(input)
    }

    fn COMMENT<'a>(input: &mut &'a str) -> __rt::R<()> {
        (|input: &mut &'a str| -> __rt::R<()> { __rt::lit(input, "//")?; __rt::until(input, |input: &mut &'a str| -> __rt::R<_> { (|input: &mut &'a str| -> __rt::R<()> { __rt::line_ending(input).map(|_| ()) })(input) })?; let _ = {  }; Ok(()) })(input)
    }

    fn value<'a>(input: &mut &'a str) -> __rt::R<Value> {
        __rt::or(input, |input: &mut &'a str| -> __rt::R<Value> { __ws(input)?; let o = object(input)?; Ok({ Value::Object(o) }) }, |input: &mut &'a str| -> __rt::R<Value> { __rt::or(input, |input: &mut &'a str| -> __rt::R<Value> { __ws(input)?; let a = array(input)?; Ok({ Value::Array(a) }) }, |input: &mut &'a str| -> __rt::R<Value> { __rt::or(input, |input: &mut &'a str| -> __rt::R<Value> { __ws(input)?; let s = __rt::string(input)?; Ok({ Value::Str(s.to_string()) }) }, |input: &mut &'a str| -> __rt::R<Value> { __rt::or(input, |input: &mut &'a str| -> __rt::R<Value> { __ws(input)?; let n = NUMBER(input)?; Ok({ Value::Num(n) }) }, |input: &mut &'a str| -> __rt::R<Value> { __rt::or(input, |input: &mut &'a str| -> __rt::R<Value> { __ws(input)?; __rt::lit(input, "true")?; Ok({ Value::Bool(true) }) }, |input: &mut &'a str| -> __rt::R<Value> { __rt::or(input, |input: &mut &'a str| -> __rt::R<Value> { __ws(input)?; __rt::lit(input, "false")?; Ok({ Value::Bool(false) }) }, |input: &mut &'a str| -> __rt::R<Value> { __ws(input)?; __rt::lit(input, "null")?; Ok({ Value::Null }) }) }) }) }) }) })
    }

    fn object<'a>(input: &mut &'a str) -> __rt::R<Vec<(String, Value)>> {
        (|input: &mut &'a str| -> __rt::R<Vec<(String, Value)>> { __ws(input)?; __rt::lit(input, "{")?; __ws(input)?; let ms = __rt::cut(__rt::list(input, |input: &mut &'a str| -> __rt::R<_> { (|input: &mut &'a str| -> __rt::R<_> { __ws(input)?; member(input) })(input) }, |input: &mut &'a str| -> __rt::R<_> { __ws(input)?; (|input: &mut &'a str| -> __rt::R<()> { __ws(input)?; __rt::lit(input, ",").map(|_| ()) })(input) }))?; __ws(input)?; __rt::cut(__rt::lit(input, "}"))?; Ok({ ms }) })(input)
    }

    fn member<'a>(input: &mut &'a str) -> __rt::R<(String, Value)> {
        (|input: &mut &'a str| -> __rt::R<(String, Value)> { __ws(input)?; let k = __rt::string(input)?; __ws(input)?; __rt::lit(input, ":")?; __ws(input)?; let v = __rt::cut(value(input))?; Ok({ (k.to_string(), v) }) })(input)
    }

    fn array<'a>(input: &mut &'a str) -> __rt::R<Vec<Value>> {
        (|input: &mut &'a str| -> __rt::R<Vec<Value>> { __ws(input)?; __rt::lit(input, "[")?; __ws(input)?; let xs = __rt::cut(__rt::list(input, |input: &mut &'a str| -> __rt::R<_> { (|input: &mut &'a str| -> __rt::R<_> { __ws(input)?; value(input) })(input) }, |input: &mut &'a str| -> __rt::R<_> { __ws(input)?; (|input: &mut &'a str| -> __rt::R<()> { __ws(input)?; __rt::lit(input, ",").map(|_| ()) })(input) }))?; __ws(input)?; __rt::cut(__rt::lit(input, "]"))?; Ok({ xs }) })(input)
    }

    fn NUMBER<'a>(input: &mut &'a str) -> __rt::R<f64> {
        __rt::labeled(input, "number", |input: &mut &'a str| -> __rt::R<f64> { (|input: &mut &'a str| -> __rt::R<f64> { let t = __rt::text(input, |input: &mut &'a str| -> __rt::R<_> { (|input: &mut &'a str| -> __rt::R<()> { __rt::opt(input, |input: &mut &'a str| -> __rt::R<_> { __rt::lit(input, "-") })?; __rt::run_of(input, 1, "digit1", |c: char| c.is_ascii_digit())?; __rt::opt(input, |input: &mut &'a str| -> __rt::R<_> { FRACTION(input) })?; Ok(()) })(input) })?; Ok({ t.parse().unwrap() }) })(input) })
    }

    fn FRACTION<'a>(input: &mut &'a str) -> __rt::R<()> {
        (|input: &mut &'a str| -> __rt::R<()> { __rt::lit(input, ".")?; __rt::run_of(input, 1, "digit1", |c: char| c.is_ascii_digit())?; let _ = {  }; Ok(()) })(input)
    }


    /// The helpers the generated parsers call: the counterpart of the crate's
    /// `src/rt.rs`, written once and copied into every generated module.
    pub mod __rt {
        use std::cell::RefCell;
        use winnow::error::{ContextError, ErrMode};
        use winnow::stream::Stream;

        pub type R<T> = winnow::ModalResult<T>;

        struct Far {
            // The fewest bytes left where a match failed, and what was expected there.
            left: usize,
            expected: Vec<String>,
            quiet: usize,
            total: usize,
        }

        thread_local! {
            static FAR: RefCell<Far> = const { RefCell::new(Far { left: usize::MAX, expected: Vec::new(), quiet: 0, total: 0 }) };
        }

        fn back<T>() -> R<T> {
            Err(ErrMode::Backtrack(ContextError::new()))
        }

        /// A failure here, expecting `what`.
        pub fn fail<T>(input: &mut &str, what: &str) -> R<T> {
            FAR.with(|f| {
                let mut f = f.borrow_mut();
                if f.quiet > 0 {
                    return;
                }
                let left = input.len();
                if left < f.left {
                    f.left = left;
                    f.expected.clear();
                }
                if left == f.left && !f.expected.iter().any(|e| e == what) {
                    f.expected.push(what.to_string());
                }
            });
            back()
        }

        /// A parse starts on `input`: positions count from here.
        pub fn start(input: &str) {
            FAR.with(|f| *f.borrow_mut() = Far { left: usize::MAX, expected: Vec::new(), quiet: 0, total: input.len() });
        }

        pub fn empty(_input: &mut &str) -> R<()> {
            Ok(())
        }

        /// The byte offset of the position, from the start of the whole input.
        pub fn pos(input: &mut &str) -> usize {
            FAR.with(|f| f.borrow().total) - input.len()
        }

        /// Runs `p` on all of `text`, skipping trailing whitespace with `ws`, and
        /// renders a failure with its line, column and what was expected.
        pub fn run<'a, T>(
            text: &'a str,
            mut p: impl FnMut(&mut &'a str) -> R<T>,
            mut ws: impl FnMut(&mut &'a str) -> R<()>,
        ) -> Result<T, String> {
            start(text);
            let mut input = text;
            let result = p(&mut input).and_then(|v| {
                ws(&mut input)?;
                if input.is_empty() { Ok(v) } else { fail(&mut input, "end of input") }
            });
            match result {
                Ok(v) => Ok(v),
                Err(_) => Err(FAR.with(|f| render(text, &f.borrow()))),
            }
        }

        fn render(text: &str, far: &Far) -> String {
            let at = text.len() - far.left.min(text.len());
            let before = &text[..at];
            let line = before.matches('\n').count() + 1;
            let column = before.rsplit('\n').next().unwrap_or("").chars().count() + 1;
            let found = match text[at..].chars().next() {
                Some(c) => format!("`{c}`"),
                None => "end of input".to_string(),
            };
            let what = far.expected.join(", ");
            if far.expected.len() > 1 {
                format!("expected one of: {what}; found {found} at line {line}, column {column}")
            } else {
                format!("expected {what}; found {found} at line {line}, column {column}")
            }
        }

        /// `# "label"`: a rule that fails where it starts is reported by its label.
        pub fn labeled<'a, T>(input: &mut &'a str, label: &str, mut p: impl FnMut(&mut &'a str) -> R<T>) -> R<T> {
            let left = input.len();
            let r = p(input);
            if let Err(ErrMode::Backtrack(_)) = r {
                FAR.with(|f| {
                    let mut f = f.borrow_mut();
                    if f.quiet == 0 && f.left == left {
                        f.expected = vec![label.to_string()];
                    }
                });
            }
            r
        }

        /// Ordered choice: `a`, or where `a` fails without a cut, `b`.
        pub fn or<'a, T>(
            input: &mut &'a str,
            mut a: impl FnMut(&mut &'a str) -> R<T>,
            mut b: impl FnMut(&mut &'a str) -> R<T>,
        ) -> R<T> {
            let cp = input.checkpoint();
            match a(input) {
                Err(ErrMode::Backtrack(_)) => {
                    input.reset(&cp);
                    b(input)
                }
                r => r,
            }
        }

        /// After a cut: a failure is final.
        pub fn cut<T>(r: R<T>) -> R<T> {
            r.map_err(|e| e.cut())
        }

        pub fn opt<'a, T>(input: &mut &'a str, mut p: impl FnMut(&mut &'a str) -> R<T>) -> R<Option<T>> {
            let cp = input.checkpoint();
            match p(input) {
                Ok(v) => Ok(Some(v)),
                Err(ErrMode::Backtrack(_)) => {
                    input.reset(&cp);
                    Ok(None)
                }
                Err(e) => Err(e),
            }
        }

        /// `p*`, `p+`, `p{min,max}`: greedy, never giving one back.
        pub fn rep<'a, T>(
            input: &mut &'a str,
            min: usize,
            max: Option<usize>,
            mut p: impl FnMut(&mut &'a str) -> R<T>,
        ) -> R<Vec<T>> {
            let mut out = Vec::new();
            while max.is_none_or(|m| out.len() < m) {
                let cp = input.checkpoint();
                let left = input.len();
                match p(input) {
                    Ok(v) => {
                        out.push(v);
                        if input.len() == left {
                            break;
                        }
                    }
                    Err(ErrMode::Backtrack(_)) => {
                        input.reset(&cp);
                        break;
                    }
                    Err(e) => return Err(e),
                }
            }
            if out.len() < min {
                return back();
            }
            Ok(out)
        }

        pub fn peek<'a, T>(input: &mut &'a str, mut p: impl FnMut(&mut &'a str) -> R<T>) -> R<T> {
            let cp = input.checkpoint();
            let r = p(input);
            input.reset(&cp);
            r
        }

        pub fn quiet<'a, T>(input: &mut &'a str, mut p: impl FnMut(&mut &'a str) -> R<T>) -> R<T> {
            FAR.with(|f| f.borrow_mut().quiet += 1);
            let r = p(input);
            FAR.with(|f| f.borrow_mut().quiet -= 1);
            r
        }

        pub fn not<'a, T>(input: &mut &'a str, mut p: impl FnMut(&mut &'a str) -> R<T>, what: &str) -> R<()> {
            let cp = input.checkpoint();
            let r = quiet(input, |i| p(i));
            input.reset(&cp);
            match r {
                Ok(_) => fail(input, what),
                Err(_) => Ok(()),
            }
        }

        pub fn guard(input: &mut &str, holds: bool, what: &str) -> R<()> {
            if holds { Ok(()) } else { fail(input, what) }
        }

        pub fn lit<'a>(input: &mut &'a str, t: &'static str) -> R<&'a str> {
            if input.starts_with(t) {
                let (head, rest) = input.split_at(t.len());
                *input = rest;
                Ok(head)
            } else {
                fail(input, &format!("`{t}`"))
            }
        }

        /// The text covered by `p`.
        pub fn text<'a, T>(input: &mut &'a str, mut p: impl FnMut(&mut &'a str) -> R<T>) -> R<&'a str> {
            let start = *input;
            p(input)?;
            Ok(&start[..start.len() - input.len()])
        }

        /// The longest run of characters in a class; `min` of them at least.
        pub fn run_of<'a>(input: &mut &'a str, min: usize, what: &str, class: impl Fn(char) -> bool) -> R<&'a str> {
            let end = input.char_indices().find(|&(_, c)| !class(c)).map(|(i, _)| i).unwrap_or(input.len());
            if input[..end].chars().count() < min {
                return fail(input, what);
            }
            let (head, rest) = input.split_at(end);
            *input = rest;
            Ok(head)
        }

        pub fn one_of(input: &mut &str, what: &str, class: impl Fn(char) -> bool) -> R<char> {
            match input.chars().next() {
                Some(c) if class(c) => {
                    *input = &input[c.len_utf8()..];
                    Ok(c)
                }
                _ => fail(input, what),
            }
        }

        pub fn default_ws(input: &mut &str) -> R<()> {
            *input = input.trim_start();
            Ok(())
        }

        pub fn ident<'a>(input: &mut &'a str) -> R<&'a str> {
            let mut chars = input.char_indices();
            match chars.next() {
                Some((_, c)) if c.is_alphabetic() || c == '_' => {}
                _ => return fail(input, "identifier"),
            }
            let end = chars.find(|&(_, c)| !(c.is_alphanumeric() || c == '_')).map(|(i, _)| i).unwrap_or(input.len());
            let (head, rest) = input.split_at(end);
            *input = rest;
            Ok(head)
        }

        /// A number of type `T`, read from an optional sign, digits and, where
        /// `float`, a fraction.
        pub fn number<T: std::str::FromStr>(input: &mut &str, signed: bool, float: bool, what: &str) -> R<T> {
            let start = *input;
            let mut rest = *input;
            if signed && rest.starts_with('-') {
                rest = &rest[1..];
            }
            let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
            if digits == 0 {
                return fail(input, what);
            }
            rest = &rest[digits..];
            if float && rest.starts_with('.') {
                let frac = rest[1..].bytes().take_while(u8::is_ascii_digit).count();
                if frac > 0 {
                    rest = &rest[1 + frac..];
                }
            }
            let t = &start[..start.len() - rest.len()];
            match t.parse::<T>() {
                Ok(v) => {
                    *input = rest;
                    Ok(v)
                }
                Err(_) => fail(input, what),
            }
        }

        /// `dec<T>(p)`: the text `p` covers, read as a `T`.
        pub fn dec<'a, T: std::str::FromStr, U>(input: &mut &'a str, p: impl FnMut(&mut &'a str) -> R<U>) -> R<T> {
            let start = *input;
            let t = text(input, p)?;
            match t.parse::<T>() {
                Ok(v) => Ok(v),
                Err(_) => {
                    *input = start;
                    fail(input, "a number that fits")
                }
            }
        }

        /// A double-quoted string; its contents, escapes as written.
        pub fn string<'a>(input: &mut &'a str) -> R<&'a str> {
            if !input.starts_with('"') {
                return fail(input, "string");
            }
            let bytes = input.as_bytes();
            let mut i = 1;
            while i < bytes.len() && bytes[i] != b'"' {
                if bytes[i] == b'\\' {
                    i += 1;
                }
                i += 1;
            }
            if i >= bytes.len() {
                return fail(input, "string");
            }
            let body = &input[1..i];
            *input = &input[i + 1..];
            Ok(body)
        }

        pub fn any(input: &mut &str) -> R<char> {
            one_of(input, "any character", |_| true)
        }

        pub fn eof(input: &mut &str) -> R<()> {
            if input.is_empty() { Ok(()) } else { fail(input, "end of input") }
        }

        pub fn line_ending<'a>(input: &mut &'a str) -> R<&'a str> {
            if input.starts_with("\r\n") {
                return lit(input, "\r\n");
            }
            if input.starts_with('\n') {
                return lit(input, "\n");
            }
            fail(input, "line ending")
        }

        /// `list(item, sep)`: zero or more `item`s, separated by `sep`.
        pub fn list<'a, T, S>(
            input: &mut &'a str,
            mut item: impl FnMut(&mut &'a str) -> R<T>,
            mut sep: impl FnMut(&mut &'a str) -> R<S>,
        ) -> R<Vec<T>> {
            let mut out = Vec::new();
            match opt(input, &mut item)? {
                Some(v) => out.push(v),
                None => return Ok(out),
            }
            loop {
                let cp = input.checkpoint();
                let next = sep(input).and_then(|_| item(input));
                match next {
                    Ok(v) => out.push(v),
                    Err(ErrMode::Backtrack(_)) => {
                        input.reset(&cp);
                        return Ok(out);
                    }
                    Err(e) => return Err(e),
                }
            }
        }

        /// `fold(item, init, step; sep, min, max)`: `item`s, separated by `sep`
        /// where there is one, each folded into the accumulator `init` builds.
        pub fn fold<'a, T, S, A>(
            input: &mut &'a str,
            min: usize,
            max: Option<usize>,
            mut item: impl FnMut(&mut &'a str) -> R<T>,
            mut sep: Option<impl FnMut(&mut &'a str) -> R<S>>,
            init: impl FnOnce() -> A,
            mut step: impl FnMut(A, T) -> A,
        ) -> R<A> {
            let mut acc = init();
            let mut n = 0;
            while max.is_none_or(|m| n < m) {
                let cp = input.checkpoint();
                let left = input.len();
                let next = match (&mut sep, n) {
                    (Some(s), k) if k > 0 => s(input).and_then(|_| item(input)),
                    _ => item(input),
                };
                match next {
                    Ok(v) => {
                        acc = step(acc, v);
                        n += 1;
                        if input.len() == left {
                            break;
                        }
                    }
                    Err(ErrMode::Backtrack(_)) => {
                        input.reset(&cp);
                        break;
                    }
                    Err(e) => return Err(e),
                }
            }
            if n < min {
                return back();
            }
            Ok(acc)
        }

        /// `recover(p, sync)`: `p`, or where it fails without a cut, everything up
        /// to and including `sync`, and `None`.
        pub fn recover<'a, T, S>(
            input: &mut &'a str,
            mut p: impl FnMut(&mut &'a str) -> R<T>,
            mut sync: impl FnMut(&mut &'a str) -> R<S>,
        ) -> R<Option<T>> {
            let cp = input.checkpoint();
            match p(input) {
                Ok(v) => return Ok(Some(v)),
                Err(ErrMode::Backtrack(_)) => input.reset(&cp),
                Err(e) => return Err(e),
            }
            loop {
                let at = input.checkpoint();
                if quiet(input, &mut sync).is_ok() {
                    return Ok(None);
                }
                input.reset(&at);
                if input.is_empty() {
                    input.reset(&cp);
                    return back();
                }
                let c = input.chars().next().unwrap();
                *input = &input[c.len_utf8()..];
            }
        }

        /// `true` or `false`.
        pub fn boolean(input: &mut &str) -> R<bool> {
            if quiet(input, |i| lit(i, "true")).is_ok() {
                return Ok(true);
            }
            if quiet(input, |i| lit(i, "false")).is_ok() {
                return Ok(false);
            }
            fail(input, "`true` or `false`")
        }

        /// A Rust character literal, `'a'` or `'\n'`, read as its character.
        pub fn char_lit(input: &mut &str) -> R<char> {
            let mut chars = input.chars();
            if chars.next() != Some('\'') {
                return fail(input, "character literal");
            }
            let c = match chars.next() {
                Some('\\') => match chars.next() {
                    Some('n') => '\n',
                    Some('t') => '\t',
                    Some('r') => '\r',
                    Some('0') => '\0',
                    Some(c) => c,
                    None => return fail(input, "character literal"),
                },
                Some(c) => c,
                None => return fail(input, "character literal"),
            };
            if chars.next() != Some('\'') {
                return fail(input, "character literal");
            }
            *input = chars.as_str();
            Ok(c)
        }

        /// `until(p)`: everything up to where `p` matches, without `p`.
        pub fn until<'a, T>(input: &mut &'a str, mut p: impl FnMut(&mut &'a str) -> R<T>) -> R<&'a str> {
            let start = *input;
            loop {
                if peek(input, |i| quiet(i, &mut p)).is_ok() {
                    return Ok(&start[..start.len() - input.len()]);
                }
                if input.is_empty() {
                    // No terminator in the rest: everything up to the end.
                    return Ok(start);
                }
                let c = input.chars().next().unwrap();
                *input = &input[c.len_utf8()..];
            }
        }
    }
}
