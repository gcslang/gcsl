//! Named types, generics, enums, types as values and object keys: running
//! programs that use them, to a value or diagnostics.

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

#[test]
fn aliases_name_types() {
    values(&[
        // An alias is the type it names: an object given it loses the
        // fields it lacks.
        (
            "type Size = { width: Int; height: Int }\nlet s: Size = { width = 3; height = 4; depth = 5 }\ns",
            "{ width = 3; height = 4 }",
        ),
        // It can be used before its declaration.
        ("let x: Later = 2\ntype Later = Int\nx", "2"),
        ("let type Small = 1 | 2\nlet x: Small = 2\nx", "2"),
        // An alias of a union is a union.
        (
            "type Mode = \"debug\" | \"release\"\nlet m: Mode | None = \"release\"\nmatch m { \"debug\" => 1; \"release\" => 2; None => 3 }",
            "2",
        ),
        // Aliases of aliases.
        (
            "type A = B\ntype B = List<Int>\nlet xs: A = [1, 2]\nxs[1]",
            "2",
        ),
        // A type declared in a block is seen in it.
        ("let n = { type N = Int\nlet x: N = 4\nx }\nn", "4"),
    ]);
}

#[test]
fn types_take_types() {
    values(&[
        (
            "type Pair<A, B> = { first: A; second: B }\nlet p: Pair<Int, String> = { first = 1; second = \"a\"; third = 3 }\np",
            "{ first = 1; second = \"a\" }",
        ),
        // A bound can use another parameter.
        (
            "type Both<T, U: T> = { a: T; b: U }\nlet x: Both<Int, 1> = { a = 5; b = 1 }\nx.a + x.b",
            "6",
        ),
        (
            "type Opt<T> = T | None\nlet x: Opt<Int> = none\nx ?? 7",
            "7",
        ),
    ]);
}

#[test]
fn types_can_refer_to_themselves() {
    values(&[(
        "type Tree = { value: Int; children: List<Tree> }
fn total(t: Tree): Int {
    let mut sum = t.value
    for c in t.children { sum += total(c) }
    sum
}
let tree: Tree = { value = 1; children = [{ value = 2; children = [] }, { value = 3; extra = true; children = [{ value = 4; children = [] }] }] }
[total(tree), tree]",
        "[10, { value = 1; children = [{ value = 2; children = [] }, { value = 3; children = [{ value = 4; children = [] }] }] }]",
    )]);
    // Through each other, and through a field that can be `none`.
    values(&[(
        "type Node = { name: String; next: Link }
type Link = Node | None
fn names(n: Node): List<String> { let next = n.next\nif next != none { [n.name, ...names(next)] } else { [n.name] } }
names({ name = \"a\"; next = { name = \"b\"; next = none } })",
        "[\"a\", \"b\"]",
    )]);
}

failures! {
    alias_of_itself: "type A = A | Int\nlet _x: A = 1",
    aliases_of_each_other: "type A = B\ntype B = A\n1",
    type_argument_outside_its_bound: "type Box<T: Int> = { v: T }\nlet _b: Box<String> = { v = \"a\" }",
    alias_shown_by_its_name: "type Size = { width: Int }\nfn f(s: Size) { s }\nf(1)",
    generic_type_without_its_types: "type Pair<A, B> = { a: A; b: B }\nlet _p: Pair = 1",
    type_declared_twice: "type T = Int\ntype T = String\n1",
    value_used_as_a_type: "let n = 3\nlet _x: n = 1",
    type_parameter_outside_its_declaration: "type Box<T> = { v: T }\nlet _x: T = 1",
    test_against_a_type_that_refers_to_itself_through_fields: "type Node = { next: Node? }\nlet x: Any = 1\nx is Node",
}
