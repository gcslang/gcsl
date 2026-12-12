//! Converting objects to and from unions without forcing their fields.

use gcsl2::diagnostics::{Color, render};
use gcsl2::{SourceMap, run};

fn check(source: &str, expected: &str) {
    let mut sources = SourceMap::new();
    let outcome = run(&mut sources, "input", source);
    assert!(
        outcome.diagnostics.is_empty(),
        "{source}\n{}",
        render(&outcome.diagnostics, &sources, Color::Never)
    );
    assert_eq!(outcome.value.unwrap().to_string(), expected, "{source}");
}

#[test]
fn generic_alias_projections_keep_distinct_arguments_and_leave_extra_fields_lazy() {
    check(
        r#"type Box<T> = { value: T }
fn read(x: { a: Box<List<Int>>; b: Box<List<Float>>; c: Box<{ key: Int }> }) { x }
let item = { value = [1]; extra = 1 / 0 }
read({ a = item; b = item; c = { value = { key = 3; extra = 1 / 0 } } })"#,
        "{ a = { value = [1] }; b = { value = [1.0] }; c = { value = { key = 3 } } }",
    );
    check(
        r#"type Box<T> = { value: T }
type Pair<T, U> = { a: Box<T>; b: Box<U> }
fn take(x: Pair<Int, Float>) { x }
let item = { value = 1; extra = 1 / 0 }
take({ a = item; b = item })"#,
        "{ a = { value = 1 }; b = { value = 1.0 } }",
    );
    check(
        r#"type Choice<T> = { value: T } | { other: T }
fn take(x: { a: Choice<Int>; b: Choice<Float>; c: Choice<Int> }) { x }
let item = { value = 1; extra = 1 / 0 }
take({ a = item; b = item; c = { other = 3 } })"#,
        "{ a = { value = 1 }; b = { value = 1.0 }; c = { other = 3 } }",
    );
    check(
        r#"type Key = distinct Int
type Box<T> = { value: T }
fn take(x: { a: Box<Key>; b: Box<Int> }) { x }
let item = { value = Key{ 7 }; extra = 1 / 0 }
take({ a = item; b = item })"#,
        "{ a = { value = Key{ 7 } }; b = { value = 7 } }",
    );
}

#[test]
fn an_inferred_union_keeps_the_fallback_object() {
    check(
        r#"fn read<P>(_p: List<P>, fallback: P): P { fallback }
let xs: List<{ seconds: Int }?> = []
read(xs, { name = "vm" })"#,
        r#"{ name = "vm" }"#,
    );
    check(
        r#"property timeout(seconds: Int)
fn read<P>(_p: Property<P>, fallback: P): P { fallback }
read(timeout, { name = "vm" })"#,
        r#"{ name = "vm" }"#,
    );
}

#[test]
fn an_exact_member_is_still_a_choice_when_it_needs_no_conversion() {
    check("let x: { a: Int } | { b: Int } = { b = 3 }\nx", "{ b = 3 }");
    check(
        "let x: { a: Int } | { a: Int; b: Int } = { a = 1; b = 2 }\nx",
        "{ a = 1; b = 2 }",
    );
    check(
        "let x: { [1]: Int } | { [1]: Int; [2]: Int } = { [1] = 3; [2] = 4 }\nx",
        "{ [1] = 3; [2] = 4 }",
    );
    check(
        "let xs: List<{ a: Int } | { b: Int }> = [{ a = 1 }, { a = 2 }]\nxs",
        "[{ a = 1 }, { a = 2 }]",
    );
    check(
        "let x: { a: Int } | { a: Int; b: Int }? = if true { { a = 1; b = 2 } } else { none }\nx",
        "{ a = 1; b = 2 }",
    );
}

#[test]
fn only_fitting_object_types_compete_for_the_most_fields() {
    check(
        r#"let x: { a: Int } | { b: Int } = { a = "wrong"; b = 3 }
x"#,
        "{ b = 3 }",
    );
    check(
        r#"let x: { a: Int; b: Float } | { a: String; b: Int } = { a = "ok"; b = 3 }
x"#,
        r#"{ a = "ok"; b = 3 }"#,
    );
    check(
        r#"let xs: List<{ a: Int } | { b: Int }> = [{ a = "x"; b = 1 }, { a = "y"; b = 2 }]
xs"#,
        "[{ b = 1 }, { b = 2 }]",
    );
    check(
        "let x: { a: Float } | { b: Int } = { a = 3; extra = 1 // 0 }\nx",
        "{ a = 3.0 }",
    );
}

#[test]
fn aliased_union_members_still_participate_in_runtime_selection() {
    check(
        "type AB = { a: Int } | { b: Float }
fn f(): AB | { c: Int } { { b = 1; extra = 2 } }
f()",
        "{ b = 1.0 }",
    );
}

#[test]
fn a_union_result_does_not_require_the_fields_of_its_only_projection() {
    check(
        "fn f<T>(x: T): T | { a: Int } { x }\nf({ b = 3 })",
        "{ b = 3 }",
    );
    check(
        "type B = distinct { b: Int }\nfn f(b: { a: Int } | B): { a: Int } | B { b }\nf(B{ b = 3 })",
        "B{ b = 3 }",
    );
}

#[test]
fn each_return_uses_its_own_source_type_to_select_the_projection() {
    check(
        r#"fn f(first: Bool): { a: Int } | { b: Float } {
    if first { return { a = 1; b = "wrong" } }
    { a = "wrong"; b = 2 }
}
[f(true), f(false)]"#,
        "[{ a = 1 }, { b = 2.0 }]",
    );
    check(
        r#"fn f(): { result: { a: Int } | { b: Float } } {
    { result = { a = "wrong"; b = 2 } }
}
f()"#,
        "{ result = { b = 2.0 } }",
    );
}

#[test]
fn declared_results_convert_nested_fields_and_keep_method_receivers() {
    check(
        "type Node = { value: Float; next: Node? }
fn f(): Node {
    { value = 1; next = { value = 2; next = none; extra = 3 }; extra = 4 }
}
f()",
        "{ value = 1.0; next = { value = 2.0; next = none } }",
    );
    check(
        r#"type Name = distinct String
fn f(): { plain: String; keep: Name } {
    { plain = Name{ "a" }; keep = Name{ "b" }; extra = 1 }
}
f()"#,
        r#"{ plain = "a"; keep = Name{ "b" } }"#,
    );
    check(
        "fn f(): { get: (): Int } {
    let base = { n = 7; fn get(): Int { n } }
    { ...base; n = 9 }
}
f().get()",
        "9",
    );
}

#[test]
fn a_field_listed_on_only_one_branch_stays_optional() {
    check(
        "fn f(flag: Bool) {
    let x: { a: Float; b?: Float } = if flag { { a = 2 } } else { { a = 1; b = 3 } }
    x
}
[f(true), f(false)]",
        "[{ a = 2.0 }, { a = 1.0; b = 3.0 }]",
    );
    check(
        "let x: { [Int]: Float } = if true { { [1] = 2 } } else { { [2] = 3 } }\nx",
        "{ [1] = 2.0 }",
    );
    check(
        r#"let x: { name: String; [String]: Float } = if false {
    { name = "a"; x = 1 }
} else { { name = "b"; y = 2 } }
x"#,
        r#"{ name = "b"; y = 2.0 }"#,
    );
}

#[test]
fn list_and_tuple_alternatives_convert_the_items_that_fit() {
    check(
        "let x: List<{ a: Int }> | List<{ b: Int }> = [{ a = 1 }]\nx",
        "[{ a = 1 }]",
    );
    check(
        "let x: [{ a: Float }] | [{ b: Int }] = [{ b = 2 }]\nx",
        "[{ b = 2 }]",
    );
    // The first list type cannot take the whole input, even though the
    // second item on its own would fit it.
    check(
        r#"let xs: List<{ b: Int }> | List<{ a: Int }> = [{ a = 1; b = "x" }, { a = 2; b = 3 }]
xs"#,
        "[{ a = 1 }, { a = 2 }]",
    );
    check(
        "fn f(xs: List<{ a: Int }> | List<{ b: Float }>) { xs }
[f([{ a = 1 }]), f([{ b = 2 }])]",
        "[[{ a = 1 }], [{ b = 2.0 }]]",
    );
    check(
        "fn f(xs: List<{ a: Int }> | [{ b: Float }]) { xs }
[f([{ a = 1 }]), f([{ b = 2 }])]",
        "[[{ a = 1 }], [{ b = 2.0 }]]",
    );
    check(
        "type A = List<{ a: Int }>
type B = List<{ b: Float }>
fn f(xs: A | B) { xs }
[f([{ a = 1 }]), f([{ b = 2 }])]",
        "[[{ a = 1 }], [{ b = 2.0 }]]",
    );
    check(
        "type A = List<{ a: Int }> | List<{ b: Float }>
fn f(xs: A | List<{ c: Float }>) { xs }
f([{ c = 2 }])",
        "[{ c = 2.0 }]",
    );
    check(
        "let x: List<{ a: Float }> | List<{ b: Int }> = if false {
    [{ a = 1 }]
} else { [{ b = 2 }] }
x",
        "[{ b = 2 }]",
    );
}

#[test]
fn direct_branches_choose_by_field_types_even_with_identical_source_keys() {
    check(
        r#"fn f(flag: Bool) {
    let value: { a: Int } | { b: Float } = if flag {
        { a = 1; b = "wrong" }
    } else { { a = "wrong"; b = 2 } }
    value
}
[f(true), f(false)]"#,
        "[{ a = 1 }, { b = 2.0 }]",
    );
    check(
        r#"type Result = { a: { x: Int } } | { b: Int }
fn f(flag: Bool): Result {
    if flag { { a = { x = 1 }; b = "unused" } }
    else { { a = { y = 1 // 0 }; b = 2 } }
}
[f(true), f(false)]"#,
        "[{ a = { x = 1 } }, { b = 2 }]",
    );
    check(
        r#"fn f(flag: Bool): { a: Int } | { b: Int } {
    return match flag {
        true => { a = 1; b = "wrong" }
        false => { a = "wrong"; b = 2 }
    }
}
[f(true), f(false)]"#,
        "[{ a = 1 }, { b = 2 }]",
    );
    check(
        r#"fn f(n: Int) {
    let value: { a: Int } | { b: Float } = if n == 0 {
        { a = 1; b = "wrong" }
    } else if n == 1 {
        { a = "wrong"; b = 2 }
    } else {
        { a = 3; b = "wrong" }
    }
    value
}
[f(0), f(1), f(2)]"#,
        "[{ a = 1 }, { b = 2.0 }, { a = 3 }]",
    );
}

#[test]
fn an_object_bound_is_not_the_exact_shape_of_an_argument() {
    check(
        "fn result<T: { a: Int }>(x: T): { a: Int } { x }
fn binding<T: { a: Int }>(x: T) { let y: { a: Int } = x; y }
fn nested<T: { a: Int }>(x: T): { row: { a: Int } } { { row = x } }
fn optional<T: { a: Int }>(x: T): { a: Int }? { x }
fn row<T: { row: { a: Int } }>(x: T): { row: { a: Int } } { x }
fn keep<T: { a: Int }>(x: T): T | { a: Int } { x }
let item = { a = 1; hidden = 2 }
[result(item), binding(item), nested(item), optional(item), row({ row = item }), keep(item)]",
        "[{ a = 1 }, { a = 1 }, { row = { a = 1 } }, { a = 1 }, { row = { a = 1 } }, { a = 1; hidden = 2 }]",
    );
}

#[test]
fn source_shapes_survive_an_inferred_function_boundary() {
    check(
        "fn make(t: Bool) {
    if t { { a = { x = 1 } } } else { { a = { y = 1 // 0 }; b = 2 } }
}
let x: { a: { x: Int } } | { b: Float } = make(false)
let y: { a: { x: Int } } | { b: Float } = make(true)
[x, y]",
        "[{ b = 2.0 }, { a = { x = 1 } }]",
    );
    check(
        r#"fn make(flag: Bool) {
    let part = { [1] = "bad"; b = 2 }
    if flag { { [1] = 1 } } else { { ...part; hidden = 1 // 0 } }
}
let x: { [1]: Int } | { b: Float } = make(false)
let y: { [1]: Int } | { b: Float } = make(true)
[x, y]"#,
        "[{ b = 2.0 }, { [1] = 1 }]",
    );
}

#[test]
fn closed_inputs_choose_their_own_conversion_even_for_open_targets() {
    check(
        r#"fn make(f: Bool) {
    if f { { tag = "a"; n = 1 } } else { { tag = "b"; n = 2; flag = true } }
}
fn read(item: { tag: "a"; n: Int; flag?: Bool } | { tag: "b"; n: Float; flag?: Bool }) { item }
[read(make(true)), read(make(false))]"#,
        r#"[{ tag = "a"; n = 1 }, { tag = "b"; n = 2.0; flag = true }]"#,
    );
    check(
        r#"type Name = distinct String
fn make(f: Bool) {
    if f { { tag = "a"; name = Name{ "a" }; ns = [1]; x = 1 // 0 } }
    else { { tag = "b"; name = Name{ "b" }; ns = [2, 3]; y = 1 // 0 } }
}
type A = { tag: "a"; name: Name; ns: [Float]; flag?: Bool }
type B = { tag: "b"; name: String; ns: [Int, Float]; flag?: Bool }
fn read(item: A | B) { item }
[read(make(true)), read(make(false))]"#,
        r#"[{ tag = "a"; name = Name{ "a" }; ns = [1.0] }, { tag = "b"; name = "b"; ns = [2, 3.0] }]"#,
    );
    check(
        r#"fn make(f: Bool) {
    if f { { tag = "a"; [1] = 1; [2] = 0 } } else { { tag = "b"; [1] = 2; [3] = 0 } }
}
fn read(item: { tag: "a"; [1]: Int; [Int]: Int } | { tag: "b"; [1]: Float; [Int]: Int }) { item }
[read(make(true)), read(make(false))]"#,
        r#"[{ tag = "a"; [1] = 1; [2] = 0 }, { tag = "b"; [1] = 2.0; [3] = 0 }]"#,
    );
}

#[test]
fn open_target_choices_keep_ties_in_order_without_reading_the_tag() {
    for (choices, expected) in [("A | B", "[1, 2, 2]"), ("B | A", "[1, 2.0, 2.0]")] {
        check(
            &format!(
                r#"type A = {{ tag: String; n: Int; flag?: Bool }}
type B = {{ tag: "b"; n: Float; flag?: Bool }}
fn a(): "a" {{ abort "unused" }}
fn b(): "b" {{ abort "unused" }}
fn make(f: Bool) {{
    if f {{ {{ tag = a(); n = 1 }} }} else {{ {{ tag = b(); n = 2; flag = true }} }}
}}
let first: {choices} = make(true)
let second: {choices} = make(false)
let direct: {choices} = {{ tag = b(); n = 2; flag = true }}
[first.n, second.n, direct.n]"#
            ),
            expected,
        );
    }
}

#[test]
fn optional_and_other_fields_do_not_prove_the_source_shape() {
    for ty in ["{ a: Int; b?: String }", "{ a: Int; [String]: String }"] {
        check(
            &format!(
                r#"fn make(t: Bool, item: {ty}) {{
    if t {{ item }} else {{ {{ a = "wrong"; b = 2 }} }}
}}
let x: {{ a: Int }} | {{ b: Float }} = make(true, {{ a = 1; b = "also present" }})
x"#
            ),
            "{ a = 1 }",
        );
    }
}

#[test]
fn a_bound_can_hide_a_mark_on_a_plain_payload() {
    check(
        r#"type Name = distinct String
fn plain<T: String>(x: T): String { x }
fn row<T: { name: String }>(x: T): { name: String } { x }
fn items<T: List<String>>(xs: T): List<String> { xs }
fn keep<T: String>(x: T): T { x }
let item = Name{ "vm" }
[plain(item), row({ name = item }).name, items([item]), keep(item)]"#,
        r#"["vm", "vm", ["vm"], Name{ "vm" }]"#,
    );
}

#[test]
fn opaque_identical_shapes_never_panic_in_a_projection() {
    let mut sources = SourceMap::new();
    let text = r#"fn make(t: Bool) {
    if t { { a = { x = 1 }; b = "wrong" } } else { { a = { y = 1 }; b = 2 } }
}
let x: { a: { x: Int } } | { b: Int } = make(false)
x"#;
    let outcome = run(&mut sources, "input", text);
    assert!(outcome.value.is_none());
    assert!(
        outcome
            .diagnostics
            .iter()
            .any(|d| d.message.contains("has no field `x`")),
        "{}",
        render(&outcome.diagnostics, &sources, Color::Never)
    );
}

#[test]
fn a_bound_branch_can_be_projected_without_changing_the_shared_object() {
    check(
        r#"fn choose(flag: Bool) {
    let item = if flag { { a = 1; b = "bad" } } else { { a = "bad"; b = 2 } }
    let first: { a: Int } | { b: Float } = item
    let second: { a: String } | { b: String } = item
    [item, first, second]
}
[choose(true), choose(false)]"#,
        r#"[[{ a = 1; b = "bad" }, { a = 1 }, { b = "bad" }], [{ a = "bad"; b = 2 }, { b = 2.0 }, { a = "bad" }]]"#,
    );
    check(
        r#"fn choose(flag: Bool): { a: Int } | { b: Float } {
    let item = match flag {
        true => { a = 1; b = "bad" }
        false => { a = "bad"; b = 2 }
    }
    item
}
[choose(true), choose(false)]"#,
        "[{ a = 1 }, { b = 2.0 }]",
    );
}

#[test]
fn a_tuple_given_as_a_list_keeps_each_items_projection() {
    check(
        r#"let items: List<{ a: Int } | { b: Float }> = [
    { a = 1; b = "bad" },
    { a = "bad"; b = 2 },
    { a = 1 // 0; b = "bad" },
]
[items[0], items[1]]"#,
        "[{ a = 1 }, { b = 2.0 }]",
    );
    check(
        r#"type A = { tag: "a"; value: { x: Int } }
type B = { tag: "b"; value: { y: Float } }
fn rows(): List<A | B> {
    [{ tag = "a"; value = { x = 1; y = 1 // 0 } },
     { tag = "b"; value = { x = 1 // 0; y = 2 } }]
}
[rows()[0].value, rows()[1].value]"#,
        "[{ x = 1 }, { y = 2.0 }]",
    );
}

#[test]
fn branch_conversion_preserves_a_discriminant_and_does_not_read_discarded_fields() {
    check(
        r#"type A = { tag: "a"; value: { x: Int } }
type B = { tag: "b"; value: { y: Float } }
fn f(flag: Bool): A | B {
    if flag {
        { tag = "a"; value = { x = 1; y = 1 // 0 } }
    } else {
        { tag = "b"; value = { x = 1 // 0; y = 2 } }
    }
}
[f(true).value, f(false).value]"#,
        "[{ x = 1 }, { y = 2.0 }]",
    );
}

#[test]
fn the_same_outer_keys_can_need_different_nested_projections() {
    check(
        "fn f(x: { a: { x: Int } } | { a: { y: Int } }) { x }
[f({ a = { x = 1 } }), f({ a = { y = 2 } })]",
        "[{ a = { x = 1 } }, { a = { y = 2 } }]",
    );
    check(
        r#"type A = { tag: "a"; value: { x: Int } }
type B = { value: { y: Float }; tag: "b" }
fn f(row: A | B) { row.value }
f({ tag = "b"; value = { x = 1 // 0; y = 2 } })"#,
        "{ y = 2.0 }",
    );
    check(
        "fn f(x: { [1]: { x: Int } } | { [1]: { y: Int } }) { x[1] }
f({ [1] = { y = 2 } })",
        "{ y = 2 }",
    );
    check(
        "type A = { a: { x: Int } }
type B = { a: { y: Float } }
fn f(x: List<A | B>) { x[1] }
f([{ a = { x = 1 // 0 } }, { a = { y = 2 } }])",
        "{ a = { y = 2.0 } }",
    );
}

#[test]
fn an_optional_list_converts_only_the_present_items_that_are_used() {
    check(
        "let xs: List<{ a: Float }>? = if true {
    [{ a = 1; extra = 2 }, { a = 1 // 0 }]
} else { none }
if xs != none { xs[0] } else { {} }",
        "{ a = 1.0 }",
    );
}
