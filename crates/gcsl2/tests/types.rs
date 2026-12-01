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

const ZLIB: &str = "let zlib = { name = \"zlib\"; jobs = 4; flags = [\"-O2\"] }\n";

#[test]
fn generics_return_what_they_were_given() {
    let cases: Vec<(String, &str)> = [
        // Bounded by a type with fewer fields, the result keeps them all,
        // and its type says so: `flags` can be read.
        (
            "fn ensureJobs<T: { jobs: Int }>(pkg: T): T { pkg }\nlet p = ensureJobs(zlib)\n[p, p.flags]",
            "[{ name = \"zlib\"; jobs = 4; flags = [\"-O2\"] }, [\"-O2\"]]",
        ),
        // A spread of a type parameter adds to what it was given.
        (
            "fn markBuilt<T>(pkg: T): { ...T; built: Bool } { { ...pkg; built = true } }\nlet p = markBuilt(zlib)\n[p, p.name, p.built]",
            "[{ name = \"zlib\"; jobs = 4; flags = [\"-O2\"]; built = true }, \"zlib\", true]",
        ),
        // And replaces one of its fields, which the bound says is there.
        (
            "fn bump<T: { jobs: Int }>(pkg: T): { ...T; jobs: Int } { { ...pkg; jobs = pkg.jobs + 1 } }\nbump(zlib)",
            "{ name = \"zlib\"; jobs = 5; flags = [\"-O2\"] }",
        ),
        // Through a list, another generic, and a binding of the result's
        // type.
        (
            "fn firsts<T>(xs: List<T>): List<T> { [xs[0]] }\nfn id<T>(x: T): T { x }\nlet ps: List<{ name: String; jobs: 4; flags: List<String> }> = firsts([id(zlib)])\nps",
            "[{ name = \"zlib\"; jobs = 4; flags = [\"-O2\"] }]",
        ),
        // Without generics, the bound's type strips the others.
        (
            "fn ensureJobs(pkg: { jobs: Int }): { jobs: Int } { pkg }\nensureJobs(zlib)",
            "{ jobs = 4 }",
        ),
    ]
    .into_iter()
    .map(|(text, expected)| (format!("{ZLIB}{text}"), expected))
    .collect();
    for (text, expected) in &cases {
        assert_eq!(value(text), *expected, "`{text}`");
    }
}

#[test]
fn type_arguments_are_inferred_or_written() {
    values(&[
        (
            "fn id<T>(x: T): T { x }\n[id(1), id<Int>(2), id(\"a\")]",
            "[1, 2, \"a\"]",
        ),
        // Written, the type is the one written: the object loses the
        // fields it lacks.
        (
            "fn id<T>(x: T): T { x }\nlet o = { a = 1; b = 2 }\nid<{ a: Int }>(o)",
            "{ a = 1 }",
        ),
        // Several places join their types.
        (
            "fn pair<T>(a: T, b: T): List<T> { [a, b] }\npair(1, \"a\")",
            "[1, \"a\"]",
        ),
        // A lambda's result gives a type parameter its type, once the
        // others are known.
        (
            "fn apply<T, U>(x: T, f: (T): U): U { f(x) }\napply(2, x => \"n{x}\")",
            "\"n2\"",
        ),
        // In a trailing block that changes the caller's bindings.
        (
            "fn each<T>(xs: List<T>, f: (T): {}) { for x in xs { f(x) } }\nlet mut total = 0\neach([1, 2, 3]) { x => total += x }\ntotal",
            "6",
        ),
        // An integer is taken as a float where the bound wants one.
        ("fn half<T: Float>(x: T): Float { x / 2 }\nhalf(3)", "1.5"),
        // A bound can name another parameter.
        (
            "fn keep<T, U: T>(_a: T, b: U): T { b }\nkeep<Int, 1>(5, 1)",
            "1",
        ),
        // A generic definition can call itself.
        (
            "fn count<T>(xs: List<T>, n: Int): Int { if n == 0 { 0 } else { 1 + count(xs, n - 1) } }\ncount([\"a\"], 3)",
            "3",
        ),
    ]);
}

#[test]
fn types_fit_without_variance_annotations() {
    values(&[
        (
            "fn size(xs: List<Int | Bool>): Int { let mut n = 0\nfor _x in xs { n += 1 }\nn }\nlet xs: List<Int> = [1, 2]\nsize(xs)",
            "2",
        ),
        (
            "type Box<T> = { v: T }\nfn get(b: Box<Int | Bool>) { b.v }\nlet b: Box<Int> = { v = 3 }\nget(b)",
            "3",
        ),
    ]);
}

const SHAPES: &str = "type Version = distinct String\ntype Rectangle = distinct { width: Int; height: Int }\ntype Port = distinct Int\n";

#[test]
fn distinct_types_are_their_own() {
    let cases: Vec<(&str, &str)> = vec![
        // The debug form shows the type, as the value is made.
        (
            "[Version{ \"1.3\" }, Rectangle{ width = 3; height = 4 }]",
            "[Version{ \"1.3\" }, Rectangle{ width = 3; height = 4 }]",
        ),
        // An alias's value is the plain value.
        (
            "type Size = { width: Int }\nSize{ width = 1 }",
            "{ width = 1 }",
        ),
        // A distinct value fits where its payload's type does, and is its
        // payload to operations.
        (
            "fn twice(s: String) { s + s }\ntwice(Version{ \"1\" })",
            "\"11\"",
        ),
        (
            "let p = Port{ 8080 }\n[p + 1, p > Port{ 80 }, \"port {p}\"]",
            "[8081, true, \"port 8080\"]",
        ),
        (
            "let r = Rectangle{ width = 3; height = 4 }\nr.width * r.height",
            "12",
        ),
        (
            "let v = Version{ \"1.3\" }\n[v < Version{ \"2.0\" }, v == Version{ \"1.3\" }, v != Version{ \"1.4\" }]",
            "[true, true, true]",
        ),
        // `is` tells them apart from plain values.
        (
            "fn describe(x: Version | String) { if x is Version { \"version {x}\" } else { \"string {x}\" } }\n[describe(Version{ \"1\" }), describe(\"1\")]",
            "[\"version 1\", \"string 1\"]",
        ),
        (
            "let x: Any = Version{ \"1\" }\n[x is String, x is Version, x is \"1\"]",
            "[true, true, false]",
        ),
        (
            "let xs: List<Version | String> = [Version{ \"a\" }, \"b\"]\nfor x in xs { match x { Version => 1; String => 2 } }",
            "[1, 2]",
        ),
        // A value given a type it fits loses its mark with the fields it
        // loses, and a spread gives the plain fields.
        (
            "let o: { width: Int } = Rectangle{ width = 3; height = 4 }\no",
            "{ width = 3 }",
        ),
        (
            "let r = Rectangle{ width = 3; height = 4 }\n{ ...r; depth = 1 }",
            "{ width = 3; height = 4; depth = 1 }",
        ),
        // A distinct type of a distinct type carries both marks.
        (
            "type Stable = distinct Version\nlet s = Stable{ Version{ \"2\" } }\n[s, s is Version, s is Stable]",
            "[Stable{ Version{ \"2\" } }, true, true]",
        ),
        // A generic returns the value with its mark.
        ("fn id<T>(x: T): T { x }\nid(Port{ 1 })", "Port{ 1 }"),
        (
            "type Names = distinct List<String>\nfor name in (Names{ [\"a\", \"b\"] }) { name + \"!\" }",
            "[\"a!\", \"b!\"]",
        ),
    ];
    for (text, expected) in cases {
        let text = format!("{SHAPES}{text}");
        assert_eq!(value(&text), expected, "`{text}`");
    }
}

failures! {
    plain_value_given_a_distinct_type: "type Version = distinct String\nlet v: Version = \"1.3\"\nv",
    distinct_value_made_from_the_wrong_payload: "type Version = distinct String\nVersion{ 3 }",
    distinct_value_compared_with_a_plain_one: "type Version = distinct String\nVersion{ \"1\" } == \"1\"",
    likely_typo_in_a_typed_value: "type Rectangle = distinct { width: Int; height: Int }\nRectangle{ widht = 3; height = 4 }",
    distinct_type_of_itself: "type D = distinct D\n1",
}

#[test]
fn ascriptions_give_types_expressions_fit() {
    values(&[
        // The type written is the expression's: a literal's widens.
        ("let mut x = (1: Int)\nx := x + 1\nx", "2"),
        ("let o = { a = 1; b = 2 }\n(o: { a: Int })", "{ a = 1 }"),
        ("(3: Float)", "3.0"),
        ("(x => x * 2: (Int): Int)(4)", "8"),
        (
            "type Mode = \"debug\" | \"release\"\nlet m = (\"debug\": Mode)\nmatch m { \"debug\" => 1; \"release\" => 2 }",
            "1",
        ),
    ]);
}

failures! {
    ascription_that_does_not_fit: "(\"a\": Int)",
    ascription_is_not_a_cast: "type Version = distinct String\n(\"1\": Version)",
    likely_typo_in_an_ascribed_object: "({ widht = 1 }: { width: Int })",
}

failures! {
    generic_bound_not_met: "fn ensureJobs<T: { jobs: Int }>(pkg: T): T { pkg }\nensureJobs({ name = \"x\" })",
    generic_definition_as_a_value: "fn id<T>(x: T): T { x }\nlet g = id\ng(1)",
    mistake_in_a_generic_body_reported_once: "fn f<T>(x: T) { x + 1 }\n[f(1), f(\"a\")]",
    type_parameter_tested: "fn f<T>(x: T) { if x is T { 1 } else { 2 } }\nf(1)",
    spread_type_parameter_given_a_number: "fn markBuilt<T>(pkg: T): { ...T; built: Bool } { { ...pkg; built = true } }\nmarkBuilt(1)",
    too_many_type_arguments: "fn id<T>(x: T): T { x }\nid<Int, Int>(1)",
    type_arguments_for_a_plain_function: "fn g(x: Int) { x }\ng<Int>(1)",
    result_keeps_the_types_it_was_given: "fn ensureJobs<T: { jobs: Int }>(pkg: T): T { pkg }\nlet a = ensureJobs({ name = \"zlib\"; jobs = 4 })\nlet n: Int = a.name\nn",
    object_with_a_field_added_is_not_the_parameter: "fn f<T: { a: Int }>(x: T): T { { ...x; extra = 1 } }\nf({ a = 1 })",
    spread_of_a_type_parameter_of_any_type: "fn f<T>(x: T): T { { ...x } }\nf({ a = 1 })",
    field_above_a_spread_of_a_type_parameter: "fn wrap<T: { b: Int }>(x: T) { { a = 1; ...x } }\nwrap({ b = 2 })",
    replacing_a_field_of_a_type_parameter_with_another_type: "fn f<T: { jobs: Int }>(x: T) { { ...x; jobs = \"many\" } }\nf({ jobs = 1 })",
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
