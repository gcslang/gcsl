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
