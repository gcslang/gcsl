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
fn a_runtime_signature_prints_every_occurrence_of_shared_fields() {
    use std::fmt::Write;

    let mut text = String::from("let v0 = { key = 1 }\n");
    let mut written = String::from("{ key: 1 }");
    for i in 0..10 {
        writeln!(text, "let v{} = {{ left = v{i}; right = v{i} }}", i + 1).unwrap();
        written = format!("{{ left: {written}; right: {written} }}");
    }
    text.push_str("let f = (_foo: typeof v10) => 1\ntypeof f");
    check(&text, &format!("(_foo: {written}): 1"));
}

#[test]
fn a_bounded_enum_and_its_members_implement_the_applied_trait() {
    check(
        "type Source<T> = trait { fn first(): T }
type E = enum Source<Int>
type E::A = Int
impl E for E::A { fn first(): Int { 1 } }
[inspect.implements(E, Source<Int>), inspect.implements(E::A, Source<Int>),
 inspect.implements(E, Source<String>), inspect.implements(E::A, Source<String>)]",
        "[true, true, false, false]",
    );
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
    check_files(files, "[Shape::Circle]");
}

fn check_files(files: MemoryHost, expected: &str) {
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
    assert_eq!(outcome.value.unwrap().to_string(), expected);
}

#[test]
fn linked_answers_share_their_impl_heads() {
    let files = MemoryHost::new()
        .with_file("/proj/mod.gcsl", "")
        .with_file(
            "/proj/source/source.gcsl",
            "type Source<T> = trait { fn first(): T }",
        )
        .with_file(
            "/proj/more/more.gcsl",
            "import Source from source
type Box<T> = distinct { value: T }
impl<T> Source<T> for Box<T> { fn first(): T { this.value } }
fn pass<T>(x: T) { x }",
        )
        .with_file(
            "/proj/main.gcsl",
            "import \"inspect\"
import Source from source
import Box, pass from more
let item = pass<Type>(Box<Int>)
[inspect.implements(item, Source<Int>), inspect.implements(item, type Source<Bool>)]",
        );
    check_files(files, "[true, false]");
}

#[test]
fn inspection_specializes_traits_on_both_sides_and_in_impl_receivers() {
    check(
        "type Source<T> = trait { fn first(): T }
type Node<T> = distinct { value: T; next: Source<T>? }
impl<T> Source<T> for Node<T> { fn first(): T { this.value } }
type Alias = Source<Int>
type Heads<T> = trait { fn head(): T }
impl<T> Heads<T> for List<Source<T>> { fn head(): T { this[0].first() } }
[inspect.implements(Alias, Source<Int>),
 inspect.implements(Source<Int>, Source<String>),
 inspect.implements(Source<Int>, Source<Int | String>),
 inspect.implements(List<Node<Int>>, Heads<Int>),
 inspect.implements(List<Node<Int>>, Heads<String>)]",
        "[true, false, true, true, false]",
    );
}

#[test]
fn a_recursive_alias_can_be_a_trait_receiver() {
    check(
        "type Source<T> = trait { fn first(): T }
type Chain = { n: Int; next: Chain? }
type Similar = { n: Int; next: Similar? }
impl Source<Int> for Chain { fn first(): Int { this.n } }
[inspect.implements(Similar, Source<Int>), inspect.implements(Chain, Source<String>)]",
        "[true, false]",
    );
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
    check(
        "type Sink<Item> = trait { fn put(item: Item): Bool }
type Narrow = distinct Int
type Broad = distinct Int
impl Sink<Int> for Narrow { fn put(_item: Int): Bool { true } }
impl Sink<Int | String> for Broad { fn put(_item: Int | String): Bool { true } }
[inspect.implements(Broad, Sink<Int>),
 inspect.implements(Narrow, Sink<Int | String>),
 inspect.implements(Sink<Int | String>, Sink<Int>),
 inspect.implements(Sink<Int>, Sink<Int | String>)]",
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
