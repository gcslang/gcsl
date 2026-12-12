//! A type held in a binding carries the arguments of a generic trait.

use std::sync::Arc;

use gcsl2::diagnostics::{Color, render};
use gcsl2::{MemoryHost, Options, SourceMap, run, run_file};
use gcsl2_check::{Declared, Modules, PRELUDE, Unit, UnitFile};
use gcsl2_runtime::{Graph, Run, RunStop};

fn check(text: &str, expected: &str) {
    let mut sources = SourceMap::new();
    let result = run(&mut sources, "test.gcsl", text);
    assert!(
        result.diagnostics.is_empty(),
        "{text}\n{}",
        render(&result.diagnostics, &sources, Color::Never)
    );
    assert_eq!(result.value.unwrap().to_string(), expected, "{text}");
}

const SOURCES: &str = r#"type Source<T> = trait { fn first(): T }
type Count = distinct Int
type Name = distinct String
impl Source<Int> for Count { fn first(): Int { this } }
impl Source<String> for Name { fn first(): String { this } }
"#;

#[test]
fn a_dynamic_test_narrows_only_to_the_requested_receivers() {
    let body = r#"fn pick(x: Any, t: Type<Source<String>>) {
    if x is t { x.first() + "!" } else { "no" }
}
let item: Any = Count{ 1 }
[item is Source<String>, pick(item, Source<String>), pick(Name{ "pkg" }, Source<String>)]"#;
    check(&format!("{SOURCES}{body}"), r#"[false, "no", "pkg!"]"#);
    check(
        &format!(
            "{SOURCES}type Either = Source<Int | String>
type Words = Source<String>
fn accepts(x: Any, t: Type) {{ x is t }}
[Source<Int> == Source<String>, Source<Int> == Count, Words == Name, Either == Count | Name,
 accepts(Count{{ 1 }}, Words), accepts(Name{{ \"pkg\" }}, Either), accepts(Count, Type<Words>)]"
        ),
        "[false, true, true, true, false, true, false]",
    );
}

#[test]
fn a_generic_receiver_is_specialized_inside_other_types() {
    check(
        r#"type Source<T> = trait { fn first(): T }
type Box<T> = distinct { value: T }
impl<T> Source<T> for Box<T> { fn first(): T { this.value } }
type Row<T> = { pkg: Source<T> }
fn accepts(x: Any, t: Type) { x is t }
let item = Box<Int>{ value = 2 }
[accepts(item, Source<Int>), accepts(item, Source<String>),
 accepts({ pkg = item }, Row<String>), accepts({ pkg = item }, Row<Int>),
 Source<Int> == Source<String>, Box<Int> == Source<Int>,
 accepts(Box<Int>, Type<Source<String>>), accepts(Box<Int>, Type<Source<Int>>)]"#,
        "[true, false, false, true, false, true, false, true]",
    );
}

#[test]
fn standard_traits_filter_each_receiver_by_the_requested_item_type() {
    check(
        r#"fn accepts(x: Any, t: Type) { x is t }
[accepts([1, 2], Iterable<Int>), accepts([1, 2], Iterable<String>),
 accepts("hello", Contains<String>), accepts("hello", Contains<Int>),
 accepts(1..3, Iterable<Int>), accepts(1..3, Iterable<String>)]"#,
        "[true, false, true, false, true, false]",
    );
}

#[test]
fn a_recursive_receiver_can_refer_back_to_the_trait() {
    check(
        r#"type Source<T> = trait { fn first(): T }
type Node<T> = distinct { value: T; next: Source<T>? }
impl<T> Source<T> for Node<T> { fn first(): T { this.value } }
fn accepts(x: Any, t: Type) { x is t }
let x = Node<Int>{ value = 2; next = none }
[accepts(x, Source<Int>), accepts(x, Source<String>), Source<Int> == Node<Int>]"#,
        "[true, false, true]",
    );
}

#[test]
fn a_contravariant_trait_keeps_an_impl_that_takes_more_types() {
    check(
        r#"type Sink<Item> = trait { fn put(item: Item): Bool }
type Narrow = distinct Int
type Broad = distinct Int
impl Sink<Int> for Narrow { fn put(_item: Int): Bool { true } }
impl Sink<Int | String> for Broad { fn put(_item: Int | String): Bool { true } }
fn accepts(x: Any, t: Type) { x is t }
[accepts(Broad{ 1 }, Sink<Int>), accepts(Narrow{ 1 }, Sink<Int | String>),
 Sink<Int> == Narrow | Broad, Sink<Int | String> == Broad]"#,
        "[true, false, true, true]",
    );
}

#[test]
fn inspection_and_dynamic_tests_use_the_same_bound() {
    check(
        r#"import "inspect"
type Source<T> = trait { fn first(): T }
type Box<T> = distinct { value: T }
impl<T: Int> Source<T> for Box<T> { fn first(): T { this.value } }
fn accepts(x: Any, t: Type) { x is t }
let bad = Box<String>{ value = "pkg" }
[accepts(bad, Source<Any>), inspect.implements(Box<String>, Source<Any>),
 accepts(Box<Int>{ value = 2 }, Source<Any>), inspect.implements(Box<Int>, Source<Any>),
 Source<Any> == Box<Int>, Source<String> == Never]"#,
        "[false, false, true, true, true, true]",
    );
}

#[test]
fn trait_bounds_consider_individual_members_of_nested_aliases() {
    for (a, b, needed, allowed) in [
        ("Choice<String>", "Choice<Bool>", "A | None", "B | Float"),
        ("Choice<String>", "Choice<Bool>", "A | A", "B | B"),
        (
            "Int | List<A>",
            "Int | { next: B? }",
            "A | None",
            "B | String",
        ),
    ] {
        check(
            &format!(
                r#"import "inspect"
type Source<T> = trait {{ fn first(): T }}
type Box<T> = distinct {{ value: T }}
type Choice<T> = Int | T
type A = {a}
type B = {b}
type Needed = {needed}
type Allowed = {allowed}
impl<T: Allowed> Source<T> for Box<T> {{ fn first(): T {{ this.value }} }}
fn accepts(x: Any, t: Type) {{ x is t }}
let item: Source<Needed> = Box<Int>{{ value = 1 }}
[item.first(), inspect.implements(Box<Int>, Source<Needed>), accepts(item, Source<Needed>),
 Source<Needed> == Box<Int>, inspect.implements(Box<String>, Source<Needed>),
 inspect.implements(Box<Bool>, Source<Needed>)]"#
            ),
            "[1, true, true, true, false, false]",
        );
    }
}

#[test]
fn a_receiver_parameter_not_in_the_trait_takes_its_specialized_bound() {
    for params in ["T, U: T", "U: T, T"] {
        check(
            &format!(
                r#"import "inspect"
type Source<T> = trait {{ fn first(): T }}
type Duo<T, U> = distinct {{ left: T; right: U }}
impl<{params}> Source<T> for Duo<T, U> {{ fn first(): T {{ this.left }} }}
fn accepts(x: Any, t: Type) {{ x is t }}
let yes: Source<Int> = Duo<Int, Int>{{ left = 2; right = 3 }}
let no = Duo<Int, String>{{ left = 2; right = "bad" }}
[yes.first(), Duo<Int, Int>{{ left = 4; right = 5 }}.first(),
 Source<Int> == Duo<Int, Int>, accepts(yes, Source<Int>), accepts(no, Source<Int>),
 inspect.implements(Duo<Int, Int>, Source<Int>), inspect.implements(Duo<Int, String>, Source<Int>)]"#
            ),
            "[2, 4, true, true, false, true, false]",
        );
    }
}

#[test]
fn an_unsatisfied_dependent_bound_cannot_supply_a_method() {
    for body in [
        "bad.first()",
        "let source: Source<Int> = bad\nsource.first()",
    ] {
        let mut sources = SourceMap::new();
        let text = format!(
            r#"type Source<T> = trait {{ fn first(): T }}
type Duo<T, U> = distinct {{ left: T; right: U }}
impl<T, U: T> Source<T> for Duo<T, U> {{ fn first(): T {{ this.right }} }}
let bad = Duo<Int, String>{{ left = 2; right = "bad" }}
{body}"#
        );
        let result = run(&mut sources, "test.gcsl", &text);
        assert!(result.value.is_none(), "{text}");
        assert!(result.diagnostics.iter().any(|d| d.is_error()), "{text}");
    }
}

#[test]
fn a_bound_chain_starts_with_the_restricted_argument_in_any_order() {
    check(
        r#"import "inspect"
type Source<T> = trait { fn first(): T }
type Trio<T, U, V> = distinct { a: T; b: U; c: V }
impl<V: List<U>, U: T, T: Int> Source<T> for Trio<T, U, V> { fn first(): T { this.a } }
fn accepts(x: Any, t: Type) { x is t }
let ok: Source<Any> = Trio<Int, Int, List<Int>>{ a = 1; b = 2; c = [3] }
let bad = Trio<Int, Int, List<String>>{ a = 1; b = 2; c = ["x"] }
[inspect.implements(Trio<Int, Int, List<Int>>, Source<Any>),
 inspect.implements(Trio<Int, Int, List<String>>, Source<Any>),
 accepts(ok, Source<Any>), accepts(bad, Source<Any>), ok.first()]"#,
        "[true, false, true, false, 1]",
    );
}

#[test]
fn a_recursive_impl_bound_must_reach_a_base_case() {
    for bounds in [
        "T: Source<U>, U: Source<T>",
        "T: Source<List<T>>, U",
        "T: Source<T>, U",
    ] {
        check(
            &format!(
                r#"import "inspect"
type Source<T> = trait {{ fn first(): T }}
type Duo<T, U> = distinct {{ left: T; right: U }}
impl<{bounds}> Source<T> for Duo<T, U> {{ fn first(): T {{ this.left }} }}
fn accepts(x: Any, t: Type) {{ x is t }}
let d = Duo<Int, Int>{{ left = 2; right = 3 }}
[accepts(d, Source<Int>), inspect.implements(Duo<Int, Int>, Source<Int>), Source<Int> == Duo<Int, Int>]"#
            ),
            "[false, false, false]",
        );
    }
    check(
        r#"import "inspect"
type Source<T> = trait { fn first(): T }
impl Source<Int> for Int { fn first(): Int { this } }
impl<T: Source<T>> Source<List<T>> for List<T> { fn first(): List<T> { this } }
fn accepts(x: Any, t: Type) { x is t }
[inspect.implements(List<List<Int>>, Source<List<List<Int>>>),
 accepts([[1]], Source<List<List<Int>>>), accepts([["bad"]], Source<List<List<Int>>>)]"#,
        "[true, true, false]",
    );
}

#[test]
fn a_recursive_impl_bound_requires_the_right_concrete_argument() {
    for bound in ["Source<T>", "Alias<T>"] {
        let source = format!(
            r#"type Source<T> = trait {{ fn first(): T }}
type Alias<T> = Source<T>
type Box<T> = distinct {{ value: T }}
impl<T: {bound}> Source<T> for Box<T> {{ fn first(): T {{ this.value.first() }} }}
"#
        );
        check(
            &format!(
                r#"{source}impl Source<Int> for Int {{ fn first(): Int {{ this }} }}
let x: Source<Int> = Box<Int>{{ value = 1 }}
[x.first() + 1, Box<Int>{{ value = 2 }}.first() + 1]"#
            ),
            "[2, 3]",
        );
        for base in [
            "",
            "impl Source<String> for Int { fn first(): String { \"bad\" } }",
        ] {
            for body in [
                "let x: Source<Int> = Box<Int>{ value = 1 }\nx.first() + 1",
                "Box<Int>{ value = 1 }.first() + 1",
            ] {
                let text = format!("{source}{base}\n{body}");
                let mut sources = SourceMap::new();
                let result = run(&mut sources, "test.gcsl", &text);
                assert!(result.value.is_none(), "{text}");
                assert!(result.diagnostics.iter().any(|d| d.is_error()), "{text}");
            }
        }
    }
}

#[test]
fn generic_aliases_keep_the_trait_argument_at_a_method_call() {
    check(
        "type Source<T> = trait { fn first(): T }
type Alias<T> = Source<T>
type Id<T> = T
type Twice<T> = Id<Id<Alias<T>>>
impl Source<Int> for Int { fn first(): Int { this } }
fn from_bound<T: Twice<T>>(x: T): T { x.first() }
fn from_alias<T>(x: Twice<T>): T { x.first() }
fn dependent<T: Alias<Int>, U: Id<T>>(x: U): Int { x.first() }
[from_bound<Int>(1), from_alias<Int>(2), dependent<Int, Int>(3)]",
        "[1, 2, 3]",
    );
}

#[test]
fn bad_alias_receivers_keep_their_own_diagnostics() {
    for (text, message) in [
        (
            "type A<T> = B<T>\ntype B<T> = A<T>\nfn read(x: A<Int>) { x.first() }\n1",
            "defined as itself",
        ),
        (
            "type Id<T> = T\nfn read<T: Id<U>, U: Id<T>>(x: T) { x.first() }\n1",
            "refers back to itself",
        ),
        (
            "type Grow<T> = Grow<List<T>>\nfn read(x: Grow<Int>) { x.first() }\n1",
            "refers to itself",
        ),
        (
            "type Visit<T> = (Visit<T>): T\nfn read(x: Visit<Int>) { x.first() }\n1",
            "can only be called",
        ),
    ] {
        let mut sources = SourceMap::new();
        let result = run(&mut sources, "test.gcsl", text);
        let report = render(&result.diagnostics, &sources, Color::Never);
        assert!(
            result.value.is_none() && report.contains(message),
            "{text}\n{report}"
        );
    }
}

#[test]
fn an_equal_depth_bound_can_still_reach_a_different_impl() {
    check(
        r#"import "inspect"
type Source<T, U> = trait { fn first(): T; fn put(x: U): Bool }
impl Source<Int, List<List<List<String>>>> for Int {
    fn first(): Int { this }
    fn put(_x: List<List<List<String>>>): Bool { true }
}
impl<T: Source<T, U>, U> Source<List<T>, U> for List<T> {
    fn first(): List<T> { this }
    fn put(_x: U): Bool { true }
}
let x: Source<List<List<Int>>, List<List<List<String>>>> = [[1]]
[x.first(), inspect.implements(List<List<Int>>, Source<List<List<Int>>, List<List<List<String>>>>)]"#,
        "[[[1]], true]",
    );
}

#[test]
fn a_growing_bound_still_checks_other_impls_for_a_base() {
    check(
        r#"import "inspect"
type Source<T> = trait { fn first(): T }
impl Source<List<Int>> for Int { fn first(): List<Int> { [this] } }
type Duo<T, U> = distinct { left: T; right: U }
impl<T: Source<List<T>>, U> Source<T> for Duo<T, U> { fn first(): T { this.left } }
let yes: Source<Int> = Duo<Int, Int>{ left = 3; right = 1 }
[yes.first(), inspect.implements(Duo<Int, Int>, Source<Int>),
 inspect.implements(Duo<String, Int>, Source<String>)]"#,
        "[3, true, false]",
    );
}

#[test]
fn argument_errors_remain_checker_errors() {
    for text in [
        "Source<Missing>",
        "Source<Int, String>",
        "fn bad<T>(x: T) { [x, Source<T>] }\n1",
    ] {
        let mut sources = SourceMap::new();
        let result = run(&mut sources, "test.gcsl", &format!("{SOURCES}{text}"));
        assert!(result.value.is_none(), "{text}");
        assert!(result.diagnostics.iter().any(|d| d.is_error()), "{text}");
    }
}

#[test]
fn a_linked_trait_keeps_impls_from_a_different_unit_without_inspection() {
    let files = MemoryHost::new()
        .with_file("/proj/mod.gcsl", "")
        .with_file(
            "/proj/src/src.gcsl",
            "type Source<T> = trait { fn first(): T }",
        )
        .with_file(
            "/proj/more/more.gcsl",
            "import Source from src
type Box<T> = distinct { value: T }
impl<T> Source<T> for Box<T> { fn first(): T { this.value } }
fn accepts(x: Any, t: Type) { x is t }",
        )
        .with_file(
            "/proj/main.gcsl",
            "import Source from src
import Box, accepts from more
let item = Box<Int>{ value = 1 }
[accepts(item, Source<Int>), accepts(item, Source<String>), Source<Int> == Box<Int>]",
        );
    let mut sources = SourceMap::new();
    let result = run_file(
        &mut sources,
        Arc::new(files),
        &Options::new(),
        "/proj/main.gcsl".as_ref(),
    )
    .unwrap();
    assert!(
        result.diagnostics.is_empty(),
        "{}",
        render(&result.diagnostics, &sources, Color::Never)
    );
    assert_eq!(result.value.unwrap().to_string(), "[true, false, true]");
}

#[test]
fn a_custom_prelude_can_supply_the_generic_trait_and_its_impls() {
    let mut sources = SourceMap::new();
    let text = "fn accepts(x: Any, t: Type) { x is t }\n[accepts(Count{ 1 }, Source<String>), Source<Int> == Count]";
    let file = sources.add("main.gcsl", text);
    let custom = format!("{PRELUDE}\n{SOURCES}");
    let language = sources.add("prelude.gcsl", custom.as_str());
    let prelude = gcsl2_syntax::parse(language, &custom);
    let mut modules = Modules::new();
    let main = modules.add(Unit {
        name: String::new(),
        files: vec![UnitFile {
            file,
            parse: gcsl2_syntax::parse(file, text),
            prelude: None,
        }],
        parent: None,
        directory: false,
        declarations: None,
        shared: None,
    });
    let declared = Declared::new(modules, (language, &prelude));
    let checked = Arc::new(declared).check_program(main, file, None);
    assert!(
        !checked.diagnostics.iter().any(|d| d.is_error()),
        "{}",
        render(&checked.diagnostics, &sources, Color::Never)
    );
    let graph = Arc::new(Graph::new(checked.program.unwrap()));
    let RunStop::Finished(Ok(value)) = Run::for_value(graph.clone(), graph.entry(), true).step()
    else {
        panic!("the custom prelude's type test failed")
    };
    assert_eq!(value.to_string(), "[false, true]");
}
