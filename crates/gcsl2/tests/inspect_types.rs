//! The type inspection primitives operate on values, not expression syntax.

use std::sync::Arc;

use gcsl2::diagnostics::{Color, render};
use gcsl2::{MemoryHost, Options, SourceMap, run, run_file};

fn check(source: &str, expected: &str) {
    let mut sources = SourceMap::new();
    let outcome = run(
        &mut sources,
        "input",
        &format!("import \"inspect\"\n{source}"),
    );
    assert!(
        outcome.diagnostics.is_empty(),
        "{source}\n{}",
        render(&outcome.diagnostics, &sources, Color::Never)
    );
    assert_eq!(outcome.value.unwrap().to_string(), expected, "{source}");
}

#[test]
fn named_fields_substitute_parameters_and_keep_declaration_order() {
    check(
        "type Pair<T> = { z: T; a: List<T>; [3]: Int }
fn reflect(t: Type) { [inspect.name(t), inspect.fields(t)] }
[reflect(Pair<Bool>), reflect(type { x: String }), reflect(Int)]",
        r#"[["Pair", { z = Bool; a = List<Bool> }], [none, { x = String }], [none, none]]"#,
    );
    check(
        "type Node = { value: Int; next: Node? }
let fields = inspect.fields(Node)
[fields?.value, fields?.next == Node | None]",
        "[Int, true]",
    );
}

#[test]
fn payloads_are_one_layer_and_keep_type_arguments() {
    check(
        "type Version = distinct String
type Box<T> = distinct { inner: T }
type Alias = Box<Version>
type Shape = enum
type Shape::Circle = { radius: Float }
[inspect.payload(Alias), inspect.payload(Shape::Circle), inspect.payload(Shape),
 inspect.payload(Int), inspect.payload(Version)]",
        "[{ inner: Version }, { radius: Float }, none, none, String]",
    );
}

#[test]
fn members_include_unused_declarations_and_are_types() {
    check(
        "type Shape = enum
type Shape::Rectangle = { height: Int }
type Shape::Circle = { radius: Float }
type Alias = Shape
let all = inspect.members(Alias)
[all, inspect.name(all[1]), inspect.members(Int)]",
        r#"[[Shape::Rectangle, Shape::Circle], "Shape::Circle", []]"#,
    );
}

#[test]
fn a_loaded_unit_can_declare_another_member() {
    let files = MemoryHost::new()
        .with_file("/proj/mod.gcsl", "")
        .with_file("/proj/shapes/shapes.gcsl", "type Shape = enum")
        .with_file(
            "/proj/more/more.gcsl",
            "import Shape from shapes\ntype Shape::Circle = { radius: Float }",
        )
        .with_file(
            "/proj/main.gcsl",
            "import \"inspect\"\nimport Shape from shapes\nimport more\ninspect.members(Shape)",
        );
    let mut sources = SourceMap::new();
    let outcome = run_file(
        &mut sources,
        Arc::new(files),
        &Options::new(),
        "/proj/main.gcsl".as_ref(),
    )
    .unwrap();
    assert!(
        outcome.diagnostics.is_empty(),
        "{}",
        render(&outcome.diagnostics, &sources, Color::Never)
    );
    assert_eq!(outcome.value.unwrap().to_string(), "[Shape::Circle]");
}

#[test]
fn only_a_trait_is_an_implementation_query() {
    check(
        "type Label = trait { fn label(): String }
impl Label for Int { fn label(): String { \"number\" } }
type Alias = Label
fn test(t: Type, constraint: Type) { inspect.implements(t, constraint) }
[test(Int, Label), test(String, Label), test(Int, Alias), test(Int, Int)]",
        "[true, false, true, false]",
    );
}

#[test]
fn implementation_arguments_are_matched_in_their_variance() {
    check(
        "type Source<Item> = trait { fn first(): Item }
type Box<T> = distinct { value: T }
impl<T> Source<T> for Box<T> { fn first(): T { this.value } }
impl Source<Int> for Int { fn first(): Int { this } }
[inspect.implements(Box<Int>, Source<Int>),
 inspect.implements(Box<String>, Source<Int>),
 inspect.implements(Int, Source<Int | String>),
 inspect.implements(Int, Source<String>)]",
        "[true, false, true, false]",
    );
}

const BOUNDED: &str = "type Source<T> = trait { fn first(): T }
type Box<T> = distinct { value: T }
impl<T: Int> Source<T> for Box<T> { fn first(): T { this.value } }
";

#[test]
fn a_trait_argument_does_not_override_an_impl_bound() {
    check(
        &format!(
            "{BOUNDED}
let x: Source<Any> = Box<Int>{{ value = 1 }}
[x.first(), inspect.implements(Box<Int>, Source<Any>),
 inspect.implements(Box<String>, Source<String>),
 inspect.implements(Box<String>, Source<Any>),
 inspect.implements(Box<Int>, Source<Int | String>)]"
        ),
        "[1, true, false, false, true]",
    );
    for item in ["String", "Any", "Int | String"] {
        let mut sources = SourceMap::new();
        // Before the check, x.first() reached an impossible dispatch.
        let text = format!(
            r#"{BOUNDED}let x: Source<{item}> = Box<String>{{ value = "bad" }}
x.first()"#
        );
        let outcome = run(&mut sources, "input", &text);
        assert!(outcome.value.is_none(), "{text}");
        assert!(
            outcome
                .diagnostics
                .iter()
                .any(|d| d.message.contains("Box<String>")),
            "{}",
            render(&outcome.diagnostics, &sources, Color::Never)
        );
    }
}
