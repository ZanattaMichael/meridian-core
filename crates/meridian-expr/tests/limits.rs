//! The most a value built by one expression may weigh.

use meridian_expr::{Expr, Kind, Scope, Template, MAX_VALUE_WEIGHT};
use meridian_value::Value;

/// Half the limit and a little more, so that two of it are over.
fn half() -> Value {
    Value::String("a".repeat(MAX_VALUE_WEIGHT / 2 + 1))
}

fn scope() -> Scope {
    Scope::new().with("var", Value::Map([("v".to_owned(), half())].into()))
}

fn refused(text: &str) {
    let error = Expr::parse(text).unwrap().eval(&scope()).expect_err(text);
    assert_eq!(error.kind, Kind::Limit, "{text}: {error}");
}

#[test]
fn a_value_that_outgrows_the_limit_is_refused() {
    for text in [
        "var.v + var.v",
        "concat([var.v], [var.v])",
        "[var.v, var.v]",
        "{a: var.v, b: var.v}",
        "join([var.v, var.v], '')",
        "format('%s%s', var.v, var.v)",
        "replace(var.v, 'a', 'aa')",
    ] {
        refused(text);
    }
}

#[test]
fn growth_from_a_small_start_is_refused_too() {
    let mut text = "'aaaaaaaaaa'".to_owned();
    for _ in 0..8 {
        text = format!("replace({text}, 'a', 'aaaaaaaaaa')");
    }
    refused(&text);
}

#[test]
fn text_with_two_interpolations_cannot_outgrow_the_limit() {
    let template = Template::parse("${{ var.v }}${{ var.v }}").unwrap();
    let error = template.eval(&scope()).expect_err("over the limit");
    assert_eq!(error.kind, Kind::Limit, "{error}");
}

#[test]
fn a_value_under_the_limit_is_built() {
    let value = Expr::parse("var.v + 'b'").unwrap().eval(&scope()).unwrap();
    let Value::String(text) = value else {
        panic!("text expected")
    };
    assert_eq!(text.len(), MAX_VALUE_WEIGHT / 2 + 2);
}
