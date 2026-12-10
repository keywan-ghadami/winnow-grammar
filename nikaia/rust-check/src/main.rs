//! The generated parsers, compiled and run. `cargo run` prints one line per
//! check and fails on the first that does not hold.

use winnow::Parser;

#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    Num(i64),
    Var(String),
    Add(Box<Expr>, Box<Expr>),
    Mul(Box<Expr>, Box<Expr>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Object(Vec<(String, Value)>),
    Array(Vec<Value>),
    Str(String),
    Num(f64),
    Bool(bool),
    Null,
}

include!("generated/calc.rs");
include!("generated/json.rs");

fn check(what: &str, got: String, want: &str) {
    assert_eq!(got, want, "{what}");
    println!("ok: {what}");
}

fn main() {
    // The README's example, through the crate's own entry: a winnow parser.
    let mut input = "2 * (x + 1)";
    let e = Calc::parse_expr().parse_next(&mut input).unwrap();
    check(
        "calc: precedence and parentheses",
        format!("{e:?}"),
        r#"Mul(Num(2), Add(Var("x"), Num(1)))"#,
    );
    check(
        "calc: left recursion folds from the left",
        format!("{:?}", Calc::parse_expr_text("1 + 2 + 3").unwrap()),
        "Add(Add(Num(1), Num(2)), Num(3))",
    );
    check(
        "calc: a missing operand, by the rule's label",
        Calc::parse_expr_text("2 * (x +").unwrap_err(),
        "expected operand; found end of input at line 1, column 9",
    );
    check(
        "json: a document with a comment",
        format!(
            "{:?}",
            Json::parse_value_text("{\"a\": [1, -2.5, true], // note\n \"b\": null}").unwrap()
        ),
        r#"Object([("a", Array([Num(1.0), Num(-2.5), Bool(true)])), ("b", Null)])"#,
    );
    check(
        "json: after a cut, no other alternative",
        Json::parse_value_text("{\"a\" 1}").unwrap_err(),
        "expected `:`; found `1` at line 1, column 6",
    );
}
