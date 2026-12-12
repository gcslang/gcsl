//! Integer-to-float conversion at typed boundaries.

use gcsl2::diagnostics::{Color, render};
use gcsl2::{SourceMap, run};

fn value(source: &str, expected: &str) {
    let mut sources = SourceMap::new();
    let outcome = run(&mut sources, "input", source);
    assert!(
        outcome.diagnostics.is_empty(),
        "{source}\n{}",
        render(&outcome.diagnostics, &sources, Color::Never)
    );
    assert_eq!(outcome.value.unwrap().to_string(), expected, "{source}");
}

fn rejects(source: &str, expected: &str) {
    let mut sources = SourceMap::new();
    let outcome = run(&mut sources, "input", source);
    let message = render(&outcome.diagnostics, &sources, Color::Never);
    assert!(
        outcome.value.is_none() && message.contains(expected),
        "{source}\n{message}"
    );
}

#[test]
fn a_type_test_cannot_convert_the_value_it_recognizes() {
    rejects(
        "let t: Type<Float> = Int\nlet x: Any = 3\nif x is t { x / 1.0 } else { 0.0 }",
        "Type<Float>",
    );
    rejects(
        "fn check(t: Type<List<Float>>) { t }\ncheck(List<Int>)",
        "Type<List<Float>>",
    );
    rejects(
        "type Row = { x: Float }\nlet t: Type<Row> = type { x: Int }\nt",
        "Type<Row>",
    );
    value(
        "let a: Type<Int | Float> = Int\nlet b: Type<Int> = type 3\nlet x: Float = 3\n[a, b, x]",
        "[Int, 3, 3.0]",
    );
}

#[test]
fn a_contextual_lambda_converts_only_the_results_that_need_it() {
    value("fn test(f: (): Float) { f() / 2.0 }\ntest(() => 2)", "1.0");
    value(
        "fn use(f: (Int): Float) { f(0) }\nuse(n => { if n == 0 { return 2 }; 0.5 })",
        "2.0",
    );
    value(
        "fn test(f: (): Float) { f() }\nlet mut n = 0\nlet a = test(() => { n += 1; n })\n[a, n]",
        "[1.0, 1]",
    );
    value(
        "fn named(): Int { 2 }\nlet f: (): Float = () => named()\nf()",
        "2.0",
    );
    value(
        "let make: (): { n: Float } = () => { n = 1; bad = 1 / 0 }\nmake().n",
        "1.0",
    );
    value(
        "fn f(x: Float) { x + 0.25 }\nlet g: (Int): Float = f\ng(2)",
        "2.25",
    );
    value("fn test(f: (): Int | Float) { f() }\ntest(() => 3)", "3");
}

#[test]
fn a_callable_value_keeps_its_own_results_when_passed_around() {
    rejects(
        "fn give(): Int { 2 }\nlet f: (): Float = give\nf() / 2.0",
        "(): Float",
    );
    rejects(
        "fn call<T>(f: (): T): T { f() }\nfn give(): Int { 2 }\ncall<Float>(give) / 2.0",
        "(): Float",
    );
    rejects(
        "fn give(): { x: Int } { { x = 2 } }\nlet f: (): { x: Float } = give\nf().x / 2.0",
        "x: Float",
    );
    value(
        "fn give(): Float { 2 }\nlet f: (): Float = give\nf() / 2.0",
        "1.0",
    );
}
