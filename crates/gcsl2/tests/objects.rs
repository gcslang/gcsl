//! Objects: spreads, keys, the methods of every object, and the methods
//! of iterables that make an object. Each test runs a program to a value
//! or to its diagnostics.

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

/// Checks each program's value.
fn values(cases: &[(&str, &str)]) {
    for (text, expected) in cases {
        assert_eq!(value(text), *expected, "`{text}`");
    }
}

#[test]
fn a_field_a_spread_may_replace_keeps_its_place() {
    values(&[
        // A map spread over a record's fields: each is there, holding its
        // own value or the map's.
        (
            "let base = { a = 1; b = 2 }
let m: { [String]: Int } = { a = 5 }
let r = { ...base; ...m }
[r.a + 1, r.b + 1]",
            "[6, 3]",
        ),
        // And over a spread whose fields the checker cannot list.
        (
            "fn f(m1: { a: Int; [String]: Int }, m2: { [String]: Int }): Int {
    let r = { ...m1; ...m2 }
    r.a
}
f({ a = 1 }, { a = 7 })",
            "7",
        ),
        // A field with a computed key keeps its type beside the spread's.
        (
            "let k: String = \"x\"
let m: { [String]: String } = { y = \"s\" }
let r = { [k] = 1; ...m }
[r[k], r[\"y\"]]",
            "[1, \"s\"]",
        ),
    ]);
}

/// `in` finds only a key the object's type lists, as a read through a
/// computed key does: an object narrowed from `Any` can hold more.
#[test]
fn in_finds_only_the_keys_the_type_lists() {
    values(&[
        (
            "fn get(): Any { { a = 1; b = \"s\" } }
let x = get()
let k: String = \"b\"
match x { { a: Int } => [k in x, k not in x, \"a\" in x]; else => [] }",
            "[false, true, true]",
        ),
        // Every key, for `Object`.
        (
            "fn get(): Any { { a = 1; b = \"s\" } }
let x = get()
let k: String = \"b\"
match x { Object => k in x; else => false }",
            "true",
        ),
    ]);
}

/// The spread that panicked at `b8c5aba`: the map's type described a field
/// it did not replace.
#[test]
fn a_map_spread_over_a_field_of_another_type() {
    insta::assert_snapshot!(failure(
        "let base = { a = 1; b = 2 }
let m: { [String]: String } = { a = \"s\" }
let r = { ...base; ...m }
(r.b ?? \"z\").upper()"
    ));
}

/// A field that an earlier spread gave, which a later one's map may
/// replace with another type, panicked at `b8c5aba` too.
#[test]
fn a_map_spread_over_an_open_field_of_another_type() {
    insta::assert_snapshot!(failure(
        "fn f(m1: { a: Int; [String]: Int }, m2: { [String]: String }): Int {
    let r = { ...m1; ...m2 }
    r.a + 1
}
f({ a = 1 }, { a = \"s\" })"
    ));
}

/// A type parameter's value may replace any field, so after it a field an
/// earlier spread gave is not known.
#[test]
fn a_type_parameter_spread_over_an_open_field() {
    insta::assert_snapshot!(failure(
        "fn f<U: { b: Int }>(u: U, m: { a: Int; [String]: Int }): Int {
    let r = { ...m; ...u }
    r.a + 1
}
f({ b = 1; a = \"s\" }, { a = 1 })"
    ));
}
