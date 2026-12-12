//! Mutable fields seen by functions bound to the finished object.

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
fn the_completed_object_must_still_supply_the_type_a_method_reads() {
    for source in [
        "let v = { mut x = 3.0; fn value() { x + 1.0 }; x := \"s\" }\nv.value()",
        "let v = { mut x = 3.0; fn value() { this.x + 1.0 }; x := \"s\" }\nv.value()",
        "let v = { mut x = 3.0; fn data() { this }; x := \"s\" }\nv.data().x + 1.0",
        "let v = { mut x = 3.0; fn get() { () => this.x + 1.0 }; x := \"s\" }\nv.get()()",
        "let v = { mut x = 3.0; fn get() { x + 1.0 }; if true { x := \"s\" } }\nv.get()",
    ] {
        rejects(source, "must still fit");
    }
}

#[test]
fn methods_only_constrain_fields_they_can_read_on_the_completed_object() {
    value(
        "let v = { mut x = 3.0; fn get() { x + 1.0 }; x := 6.0 }\nv.get()",
        "7.0",
    );
    value(
        "let v = { mut x = 3.0; fn get() { this.x + 1.0 }; x := \"s\"; x := 6.0 }\nv.get()",
        "7.0",
    );
    value(
        "let v = { mut x = 3.0; y = 7; fn get() { this.y }; x := \"s\" }\n[v.x, v.get()]",
        "[\"s\", 7]",
    );
    value(
        "let v = { mut x = 3.0; x := 4.0; let x = 1; fn get() { x }; x2 = get() }\nv.x2",
        "1",
    );
    value("let v = { mut x = 3.0; x := \"s\" }\nv.x", "\"s\"");
}

#[test]
fn a_copied_method_reads_the_completed_object_too() {
    rejects(
        "let base = { x = 1.0; fn value() { x + 1.0 } }\nlet v = { ...base; mut x: Any = 3.0; x := \"s\" }\nv.value()",
        "replaces",
    );
    for source in [
        "let base = { x = 1.0; fn value() { x + 1.0 } }\nlet v = { mut x = 3.0; ...base; x := \"s\" }\nv.value()",
        "let base = { x = 1.0; fn value() { x + 1.0 } }\nlet v = { x: Any = \"s\"; ...base; ...{ x = \"s\" } }\nv.value()",
        "let base = { x = 1.0; fn value() { x + 1.0 } }\nlet v = { ...base; mut x = 3.0; x := \"s\" }\nv.value()",
        "let base = { x = 1.0; fn value() { x + 1.0 } }\nlet v = { ...base; mut x = 3.0; x := 4 }\nv.value()",
    ] {
        rejects(source, "must still fit");
    }
    value(
        "let base = { x = 1.0; fn value() { x + 1.0 } }\nlet v = { ...base; mut x = 3.0; x := \"s\"; x := 4.0 }\nv.value()",
        "5.0",
    );
    value(
        "let base = { x = 2.0 }\nlet v = { ...base; mut x = 3.0; x := \"s\" }\nv.x",
        "\"s\"",
    );
    value(
        "let base = { x = 1.0; fn value() { x + 1.0 } }\nlet v = { ...base; mut x = 3.0; value = () => 8.0; x := \"s\" }\n[v.x, v.value()]",
        "[\"s\", 8.0]",
    );
    value(
        "let base = { x = 1.0; fn value() { x + 1.0 } }\nlet v = { ...base; mut x = 3; x := 4.0 }\nv.value()",
        "5.0",
    );
}
