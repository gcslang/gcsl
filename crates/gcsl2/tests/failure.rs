//! Failure: `throw`, `try` and `catch`, the errors code can throw, guards,
//! and how failure and laziness meet.
//!
//! The test of failure and laziness is that a program gives the answer it
//! would in a language that is not lazy, except that a failure in a value
//! nobody needs does not happen. Each case here is one where getting a
//! rule wrong would change the answer. A list whose length is not known
//! before the program runs, as `xs` is in these, fails only while it runs.

use gcsl2::diagnostics::{Color, render};
use gcsl2::{SourceMap, run};

/// The value of `text`, as it is shown. The program must run without any
/// diagnostic, not even a warning.
fn value(text: &str) -> String {
    let mut sources = SourceMap::new();
    let outcome = run(&mut sources, "input", text);
    match outcome.value {
        Some(value) if outcome.diagnostics.is_empty() => value.to_string(),
        _ => panic!(
            "`{text}` failed or warned:\n{}",
            render(&outcome.diagnostics, &sources, Color::Never)
        ),
    }
}

/// The rendered diagnostics for `text`, which must fail.
fn failure(text: &str) -> String {
    let mut sources = SourceMap::new();
    let outcome = run(&mut sources, "input", text);
    match outcome.value {
        Some(value) => panic!("`{text}` should fail, but gave {value}"),
        None => render(&outcome.diagnostics, &sources, Color::Never),
    }
}

/// The rendered diagnostics for `text`, which must run, with warnings,
/// followed by its value.
fn warned(text: &str) -> String {
    let mut sources = SourceMap::new();
    let outcome = run(&mut sources, "input", text);
    let rendered = render(&outcome.diagnostics, &sources, Color::Never);
    match outcome.value {
        Some(value) if !outcome.diagnostics.is_empty() => format!("{rendered}value: {value}"),
        _ => panic!("`{text}` should run with warnings:\n{rendered}"),
    }
}

/// Checks each program's value.
fn values(cases: &[(&str, &str)]) {
    for (text, expected) in cases {
        assert_eq!(value(text), *expected, "`{text}`");
    }
}

/// A list of two items whose length is not known before the program runs.
const XS: &str = "let xs: List<Int> = [1, 2]\n";

fn with_xs(text: &str) -> String {
    format!("{XS}{text}")
}

#[test]
fn a_try_settles_its_result_before_choosing_a_side() {
    // The object has a field that fails: the `try` gives the fallback,
    // whole, never the object with its other field.
    assert_eq!(
        value(&with_xs(
            "let config = try { { host = \"h\"; port = xs[5] } } catch { { host = \"localhost\"; port = 80 } }\n[config.host, config.port]"
        )),
        r#"["localhost", 80]"#
    );
    // So does a list with an item that fails, however deep.
    assert_eq!(
        value(&with_xs(
            "let got = try [[1], [xs[5]]] catch [[0]]\ngot[0][0]"
        )),
        "0"
    );
}

#[test]
fn a_failure_is_handled_where_its_code_is_written() {
    // Defined outside, needed inside: not this `try`'s failure.
    insta::assert_snapshot!(failure(&with_xs(
        "let bad = xs[5]\nlet x = try bad catch 0\nx"
    )));
}

#[test]
fn an_unused_local_in_a_try_never_runs() {
    assert_eq!(
        value(&with_xs(
            "let y = try { let _unused = xs[9]; 5 } catch 0\ny"
        )),
        "5"
    );
}

#[test]
fn a_try_is_lazy() {
    // Nothing on a `try`'s line runs until its value is needed: here it
    // never is.
    assert_eq!(value(&with_xs("let _v = try xs[5] catch xs[6]\n1")), "1");
}

#[test]
fn throw_and_catch() {
    values(&[
        ("try (throw \"no\") catch 1", "1"),
        (
            "x = try (throw \"no\") catch err { Error::Message => \"{err}\" }",
            "{ x = \"no\" }",
        ),
        ("try 1 // 0", "Error::DivisionByZero{}"),
        (
            "fn half(n: Int): Int { if n % 2 != 0 { throw \"odd\" }; n // 2 }\n[try half(4) catch -1, try half(3) catch -1]",
            "[2, -1]",
        ),
    ]);
}

#[test]
fn errors_flow_through_callables() {
    // `apply` throws what the callable given to it throws, so the arms
    // need no `else`.
    assert_eq!(
        value(
            "fn apply(f: (Int): Int, x: Int): Int { f(x) }\ntry apply(n => n // 0, 1) catch err { Error::DivisionByZero => 0 }"
        ),
        "0"
    );
}

#[test]
fn a_try_around_code_that_cannot_fail_is_warned_about() {
    insta::assert_snapshot!(warned("try 1 + 1 catch 0"));
}
