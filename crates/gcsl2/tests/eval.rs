//! Evaluating expressions from source text to a value or diagnostics.

use gcsl2::diagnostics::{Color, render};
use gcsl2::{MAX_NESTING, SourceMap, eval_expression};

/// The value of `text`, as it is shown.
fn value(text: &str) -> String {
    let mut sources = SourceMap::new();
    match eval_expression(&mut sources, "input", text) {
        Ok(value) => value.to_string(),
        Err(diagnostics) => panic!(
            "`{text}` failed:\n{}",
            render(&diagnostics, &sources, Color::Never)
        ),
    }
}

/// The rendered diagnostics for `text`, which must fail.
fn failure(text: &str) -> String {
    let mut sources = SourceMap::new();
    match eval_expression(&mut sources, "input", text) {
        Ok(value) => panic!("`{text}` should fail, but gave {value}"),
        Err(diagnostics) => render(&diagnostics, &sources, Color::Never),
    }
}

/// Checks each expression's value. Expected values are Python's, except
/// where a comment says otherwise.
fn values(cases: &[(&str, &str)]) {
    for (text, expected) in cases {
        assert_eq!(value(text), *expected, "`{text}`");
    }
}

#[test]
fn integer_arithmetic() {
    values(&[
        ("1 + 2 * 3", "7"),
        ("(1 + 2) * 3", "9"),
        ("10 - 2 - 3", "5"),
        ("7 // 2", "3"),
        ("-7 // 2", "-4"),
        ("7 // -2", "-4"),
        ("-7 % 2", "1"),
        ("7 % -2", "-1"),
        ("2 ** 10", "1024"),
        ("0 ** 0", "1"),
        ("2 ** 100", "1267650600228229401496703205376"),
        ("-2 ** 2", "-4"),
        ("(-2) ** 2", "4"),
        ("2 ** 3 ** 2", "512"),
        ("- - 3", "3"),
        ("0xff + 0o17 + 0b101", "275"),
        ("1_000_000", "1000000"),
        ("9223372036854775807 + 1", "9223372036854775808"),
    ]);
}

#[test]
fn true_division_gives_a_float() {
    values(&[
        ("6 / 3", "2.0"),
        ("1 / 3", "0.3333333333333333"),
        ("(2 ** 53 + 1) / 1", "9007199254740992.0"),
        ("1 / 2 ** 1074", "5e-324"),
        ("-1 / 2", "-0.5"),
    ]);
}

#[test]
fn float_arithmetic() {
    values(&[
        ("0.1 + 0.2", "0.30000000000000004"),
        ("1 + 2.5", "3.5"),
        ("2.5 * 2", "5.0"),
        ("-7.0 // 2.0", "-4.0"),
        ("-7.0 % 2.0", "1.0"),
        ("7.0 % -2.0", "-1.0"),
        ("-0.5 // 1.0", "-1.0"),
        ("0.5 % -1.0", "-0.5"),
        ("7 // 2.0", "3.0"),
        ("2.0 ** -1", "0.5"),
        ("2 ** 0.5", "1.4142135623730951"),
        ("1e16", "1e16"),
        ("1.5e-3", "0.0015"),
        ("1e-400", "0.0"),
        ("-0.0", "-0.0"),
    ]);
}

#[test]
fn logical_operators() {
    values(&[
        ("true and false", "false"),
        ("true or false", "true"),
        ("not true", "false"),
        ("not not true", "true"),
        // `and` binds tighter than `or`, and `not` tighter than both.
        ("true or false and false", "true"),
        ("not true or true", "true"),
        ("not false and false", "false"),
        // `not` binds looser than comparisons.
        ("not 1 == 2", "true"),
        ("1 < 2 and 2 < 3", "true"),
    ]);
}

#[test]
fn logical_operators_stop_early() {
    // The second operand would fail if it were evaluated.
    values(&[
        ("false and 1 // 0 == 0", "false"),
        ("true or 1 // 0 == 0", "true"),
    ]);
    assert!(failure("true and 1 // 0 == 0").starts_with("error: division by zero"));
}

#[test]
fn comparison_chains() {
    values(&[
        ("1 < 2 < 3", "true"),
        ("0 <= 5 < 10", "true"),
        ("0 <= 10 < 10", "false"),
        ("3 > 2 >= 2 > 1", "true"),
        ("1 < 2.5 < 3", "true"),
        // A chain stops at the first false comparison, so the operand after
        // it is never evaluated.
        ("3 < 2 < 1 // 0", "false"),
        ("(1 < 2) == true", "true"),
    ]);
    assert!(failure("1 < 2 < 1 // 0").starts_with("error: division by zero"));
}

#[test]
fn comparisons() {
    values(&[
        ("1 < 2", "true"),
        ("2 <= 1", "false"),
        ("1 == 1.0", "true"),
        ("1 != 1.5", "true"),
        ("2 ** 53 + 1 > 9007199254740992.0", "true"),
        ("2 ** 1024 > 1e308", "true"),
        ("0.0 == -0.0", "true"),
        ("true == true", "true"),
        ("true != false", "true"),
        ("(1 < 2) == true", "true"),
        ("1 + 1 == 2", "true"),
    ]);
}

#[test]
fn nesting_up_to_the_limit_evaluates() {
    // The root and the innermost literal take a level each, and each `(-`
    // takes two: the parentheses and the negation.
    let pairs = (MAX_NESTING as usize - 2) / 2;
    let text = format!("{}1{}", "(-".repeat(pairs), ")".repeat(pairs));
    let expected = if pairs.is_multiple_of(2) { "1" } else { "-1" };
    assert_eq!(value(&text), expected);
}

#[test]
fn deeper_nesting_is_refused_once_by_every_stage() {
    for text in [
        format!("{}1{}", "(".repeat(100_000), ")".repeat(100_000)),
        vec!["1"; 100_000].join(" + "),
    ] {
        let rendered = failure(&text);
        assert_eq!(rendered.matches("error:").count(), 1, "{rendered}");
        assert!(rendered.starts_with("error: this expression is nested too deeply"));
    }
}

macro_rules! failures {
    ($($name:ident: $text:expr,)*) => {
        $(
            #[test]
            fn $name() {
                insta::assert_snapshot!(failure($text));
            }
        )*
    };
}

failures! {
    integer_division_by_zero: "1 // (2 - 2)",
    true_division_by_zero: "1 / 0",
    float_division_by_zero: "1.0 % 0.0",
    negative_integer_exponent: "2 ** -1",
    float_overflow: "1e308 * 10",
    float_literal_too_large: "1e400",
    integer_too_large: "2 ** 2 ** 21",
    integer_literal_too_large_for_float: "2 ** 1024 + 0.5",
    zero_to_negative_power: "0.0 ** -1",
    negative_to_fractional_power: "(-8.0) ** 0.5",
    adding_a_boolean: "true + 1",
    ordering_booleans: "true < false",
    negating_a_boolean: "-true",
    comparing_a_number_with_a_boolean: "1 == true",
    syntax_and_type_errors_together: "(true + 1) * (2 +",
    errors_are_reported_once: "(1 +) + true",
    comparing_a_comparison_in_parentheses: "(1 < 2) < 3",
    chain_pointing_both_ways_is_reported_once: "1 < 2 > 0",
    wrong_type_in_a_chain: "1 < true < 3",
    and_on_a_number: "1 and true",
    or_on_two_numbers: "1 or 2",
    not_on_a_number: "not 1",
}
