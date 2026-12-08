//! `Thunk<R>` parameters: an argument given to one is wrapped, not
//! computed where it is written, and runs each time the thunk is called.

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

/// Checks each program's value, and that the same program with each
/// wrapped argument written as a lambda gives the same.
fn values(cases: &[(&str, &str, &str)]) {
    for (wrapped, lambda, expected) in cases {
        assert_eq!(value(wrapped), *expected, "`{wrapped}`");
        assert_eq!(value(lambda), *expected, "`{lambda}`");
    }
}

#[test]
fn an_argument_runs_each_time_the_thunk_is_called() {
    values(&[
        (
            "fn twice(body: Thunk<Int>): Int { body() + body() }\ntwice(3 * 4)",
            "fn twice(body: Thunk<Int>): Int { body() + body() }\ntwice(() => 3 * 4)",
            "24",
        ),
        (
            "fn retry(times: Int, body: Thunk<Int>): Int { let mut total = 0; for _ in 0..times { total += body() }; total }\nretry(3, 2 + 5)",
            "fn retry(times: Int, body: Thunk<Int>): Int { let mut total = 0; for _ in 0..times { total += body() }; total }\nretry(3, () => 2 + 5)",
            "21",
        ),
        (
            "fn retry(times: Int, body: Thunk<Int>): Int { body() * times }\nretry(body = 2 + 5, times = 3)",
            "fn retry(times: Int, body: Thunk<Int>): Int { body() * times }\nretry(body = () => 2 + 5, times = 3)",
            "21",
        ),
    ]);
}

#[test]
fn an_argument_the_thunk_never_calls_never_runs() {
    values(&[(
        "fn never(_body: Thunk<Int>): Int { 0 }\nnever(1 // 0)",
        "fn never(_body: Thunk<Int>): Int { 0 }\nnever(() => 1 // 0)",
        "0",
    )]);
}

#[test]
fn a_failure_is_caught_where_the_thunk_is_called() {
    values(&[(
        "fn safe(escaping body: Thunk<Int>): Int { try body() catch 0 }\n[safe(1 // 0), safe(6 // 2)]",
        "fn safe(escaping body: Thunk<Int>): Int { try body() catch 0 }\n[safe(() => 1 // 0), safe(() => 6 // 2)]",
        "[0, 3]",
    )]);
    // A value that is not wrapped is made where it is written, and its
    // failure is not the callee's to catch.
    insta::assert_snapshot!(failure(
        "fn safe(value: Int): Int { try value catch 0 }\nsafe(1 // 0)"
    ));
}

#[test]
fn a_trailing_block_fills_a_thunk_parameter() {
    values(&[(
        "fn run(body: Thunk<Int>): Int { body() }\nrun() { let x = 2; x * 3 }",
        "fn run(body: Thunk<Int>): Int { body() }\nrun(() => { let x = 2; x * 3 })",
        "6",
    )]);
}

#[test]
fn an_argument_that_is_a_thunk_already_is_passed_as_it_is() {
    values(&[
        (
            "fn run(body: Thunk<Int>): Int { body() }\nfn twice(body: Thunk<Int>): Int { run(body) + run(body) }\ntwice(4)",
            "fn run(body: Thunk<Int>): Int { body() }\nfn twice(body: Thunk<Int>): Int { run(() => body()) + run(() => body()) }\ntwice(() => 4)",
            "8",
        ),
        (
            "fn run(body: Thunk<Int>): Int { body() }\nlet holder = { make = () => 7 }\nrun(holder.make)",
            "fn run(body: Thunk<Int>): Int { body() }\nlet holder = { make = () => 7 }\nrun(() => holder.make())",
            "7",
        ),
        (
            "fn run(body: Thunk<Int>): Int { body() }\nfn make(): Thunk<Int> { () => 9 }\nrun(make())",
            "fn run(body: Thunk<Int>): Int { body() }\nfn make(): Thunk<Int> { () => 9 }\nrun(() => make()())",
            "9",
        ),
        (
            // A callable that needs an argument is not a thunk, so it is
            // wrapped.
            "fn run(body: Thunk<(Int): Int>): Int { body()(5) }\nfn double(x: Int): Int { x * 2 }\nrun(double)",
            "fn run(body: Thunk<(Int): Int>): Int { body()(5) }\nfn double(x: Int): Int { x * 2 }\nrun(() => double)",
            "10",
        ),
    ]);
}

#[test]
fn a_generic_thunk_takes_its_type_from_the_argument() {
    values(&[(
        "fn run<T>(body: Thunk<T>): T { body() }\n[run(1 + 1), run(\"a\"), run([1, 2])]",
        "fn run<T>(body: Thunk<T>): T { body() }\n[run(() => 1 + 1), run(() => \"a\"), run(() => [1, 2])]",
        "[2, \"a\", [1, 2]]",
    )]);
}

#[test]
fn an_escaping_thunk_can_be_stored() {
    values(&[(
        "fn keep(escaping body: Thunk<Int>): List<Thunk<Int>> { [body, body] }\nlet kept = keep(20 + 1)\nkept[0]() + kept[1]()",
        "fn keep(escaping body: Thunk<Int>): List<Thunk<Int>> { [body, body] }\nlet kept = keep(() => 20 + 1)\nkept[0]() + kept[1]()",
        "42",
    )]);
}

#[test]
fn each_argument_to_a_rest_of_thunks_is_wrapped() {
    values(&[(
        "fn all(...bodies: Thunk<Int>): List<Int> { for body in bodies { body() } }\nall(1, 2 + 1, 10 // 2)",
        "fn all(...bodies: Thunk<Int>): List<Int> { for body in bodies { body() } }\nall(() => 1, () => 2 + 1, () => 10 // 2)",
        "[1, 3, 5]",
    )]);
}

#[test]
fn a_call_only_thunk_cannot_be_stored() {
    insta::assert_snapshot!(failure(
        "fn keep(body: Thunk<Int>): List<Thunk<Int>> { [body] }\nkeep(1)"
    ));
}

#[test]
fn an_argument_of_the_wrong_type_is_reported_as_written() {
    insta::assert_snapshot!(failure(
        "fn run(body: Thunk<Int>): Int { body() }\nrun(\"one\")"
    ));
}

#[test]
fn an_ordered_argument_is_refused() {
    insta::assert_snapshot!(failure(
        "fn run(body: Thunk<{}>): {} { body() }\nrun(print(1))"
    ));
}

#[test]
fn an_ordered_trailing_block_is_refused() {
    insta::assert_snapshot!(failure(
        "fn run(body: Thunk<{}>): {} { body() }\nrun() { print(1) }"
    ));
}

#[test]
fn a_return_in_a_wrapped_argument_is_refused() {
    insta::assert_snapshot!(failure(
        "fn run(body: Thunk<Int>): Int { body() }\nfn first(xs: List<Int>): Int {\n    run(if xs.len() == 0 { return 0 } else { xs[0] })\n}\nfirst([])"
    ));
}

#[test]
fn a_return_in_a_lambda_inside_a_wrapped_argument_leaves_the_lambda() {
    values(&[(
        "fn run(body: Thunk<Int>): Int { body() }\nfn apply(f: (Int): Int): Int { f(2) }\nrun(apply(x => { return x * 3 }))",
        "fn run(body: Thunk<Int>): Int { body() }\nfn apply(f: (Int): Int): Int { f(2) }\nrun(() => apply(x => { return x * 3 }))",
        "6",
    )]);
}

#[test]
fn thunk_needs_the_type_of_its_result() {
    insta::assert_snapshot!(failure("fn run(_body: Thunk): Int { 1 }\nrun(1)"));
}

#[test]
fn thunk_is_shown_as_written() {
    insta::assert_snapshot!(failure("let t: Thunk<Int> = () => 1\nlet n: Int = t\nn"));
}
