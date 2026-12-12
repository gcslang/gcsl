//! Traits, `impl` blocks and methods, and the prelude: running programs
//! that use them, to a value or diagnostics.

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

const ORDERED: &str = "type Ordered = trait {
    fn compare(other: This): Int
    fn max(other: This): This { if this.compare(other) > 0 { this } else { other } }
}
impl Ordered for Int {
    fn compare(other: This): Int { if this < other { -1 } else if this > other { 1 } else { 0 } }
}
";

#[test]
fn methods_of_a_trait_and_its_defaults() {
    values(&[
        (&format!("{ORDERED}let x = 3.compare(5)\nx"), "-1"),
        // A default method, which an `impl` gets without writing it.
        (&format!("{ORDERED}let x = 3.max(5)\nx"), "5"),
        // An `impl` can give its own.
        (
            "type T = trait { fn name(): String { \"default\" } }
impl T for Int { fn name(): String { \"int\" } }
impl T for Bool { }
let x = [1.name(), true.name()]
x",
            r#"["int", "default"]"#,
        ),
    ]);
}

#[test]
fn structural_conflicts_include_empty_impls_and_each_shared_member_once() {
    let diagnostics = failure(
        "type T = trait { fn fallback(): Int { 7 } }
impl T for { a: Int } {}
impl { a: Int } {
    fn one(): Int { 1 }
    static two = 2
}
impl T for { a: Int } {}
impl { a: Int } {
    fn one(): Int { 1 }
    fn two(): Int { 2 }
}
1",
    );
    let errors: Vec<_> = diagnostics
        .lines()
        .filter_map(|line| line.strip_prefix("error: "))
        .collect();
    assert_eq!(
        errors,
        [
            "two `impl`s of `T` apply to some of the same values",
            "two methods `one` apply to some of the same values",
            "`two` is defined twice for this type",
        ]
    );
}

#[test]
fn methods_of_a_type() {
    values(&[
        // `impl Type` adds methods, which use `this`.
        (
            "type Version = distinct String
impl Version {
    fn text(): String { (this: String) }
    fn shout(): String { \"{this.text()}!\" }
}
let x = Version{ \"1.3\" }.shout()
x",
            r#""1.3!""#,
        ),
        // A `static fn` is called on the type's name.
        (
            "type Version = distinct String
impl Version {
    static fn parse(text: String): Version { Version{ text } }
}
let x = Version.parse(\"1.3\")
x",
            r#"Version{ "1.3" }"#,
        ),
        // Type parameters after `impl`.
        (
            "impl<T> List<T> { fn second(): T { this[1] } }
let x = [\"a\", \"b\"].second()
x",
            r#""b""#,
        ),
        // A method read without a call stays bound to its value.
        (
            "impl Int { fn twice(): Int { this * 2 } }
let f = 21.twice
let x = f()
x",
            "42",
        ),
    ]);
}

#[test]
fn partial_methods_report_missing_types_in_order_around_the_first_match() {
    for members in [
        "Int | String | Bool | Float",
        "String | Int | Bool | Float",
        "String | Bool | Float | Int",
    ] {
        let diagnostic = failure(&format!(
            "impl Int {{ fn twice(): Int {{ this * 2 }} }}
             fn f(x: {members}): Int {{ x.twice() }}
             f(1)"
        ));
        assert!(
            diagnostic.contains("this can be `String | Bool | Float`"),
            "{diagnostic}"
        );
    }
}

#[test]
fn an_impl_applies_to_every_value_whose_type_fits_inside_its_type() {
    values(&[
        // Any type expression: every object, or any object with fields.
        (
            "impl { [Any]: Any } { fn describe(): String { \"an object\" } }
let x = { a = 1 }.describe()
x",
            r#""an object""#,
        ),
        (
            "impl { width: Float; height: Float } { fn area(): Float { this.width * this.height } }
let x = { width = 2.0; height = 3.0; name = \"r\" }.area()
x",
            "6.0",
        ),
        // An alias is the type it names, so its methods are every string's.
        (
            "type Name = String
impl Name { fn shout(): String { \"{this}!\" } }
let x = \"hi\".shout()
x",
            r#""hi!""#,
        ),
        // The most specific method wins: a distinct type's own beats one for
        // every object with its fields.
        (
            "type Rect = distinct { width: Float; height: Float }
impl { width: Float; height: Float } { fn area(): Float { this.width * this.height } }
impl Rect { fn area(): Float { 0.0 } }
let x = [{ width = 2.0; height = 3.0 }.area(), Rect{ width = 2.0; height = 3.0 }.area()]
x",
            "[6.0, 0.0]",
        ),
        // A blanket `impl` for a trait applies to every type that
        // implements it.
        (
            "type Describe = trait { fn describe(): String }
impl Describe for ToString { fn describe(): String { \"the text {this}\" } }
let x = [3.describe(), \"s\".describe()]
x",
            r#"["the text 3", "the text s"]"#,
        ),
    ]);
}

#[test]
fn a_method_that_returns_this_keeps_the_callers_type() {
    values(&[(
        "type Ordered = trait {
    fn compare(other: This): Int
    fn max(other: This): This { if this.compare(other) > 0 { this } else { other } }
}
impl Ordered for { width: Int; height: Int } {
    fn compare(other: This): Int { this.width * this.height - other.width * other.height }
}
fn biggest<T: Ordered>(a: T, b: T): T { a.max(b) }
let x = biggest({ width = 2; height = 3; name = \"small\" }, { width = 3; height = 3; name = \"big\" })
x",
        r#"{ width = 3; height = 3; name = "big" }"#,
    )]);
}

#[test]
fn a_trait_has_its_members_whatever_its_impls() {
    values(&[
        // A default method can call another member before any `impl`.
        (
            "type Ordered = trait {
    fn compare(other: This): Int
    fn max(other: This): This { if this.compare(other) > 0 { this } else { other } }
}
let x = 1
x",
            "1",
        ),
        // Through the trait, the trait's method is called, not another of
        // the same name.
        (
            "type Named = trait { fn name(): String }
impl Named for { id: Int } { fn name(): String { \"named\" } }
type Tagged = distinct { id: Int }
impl Tagged { fn name(): String { \"tagged\" } }
fn call(x: Named): String { x.name() }
let x = [call({ id = 1 }), Tagged{ id = 1 }.name()]
x",
            r#"["named", "tagged"]"#,
        ),
        // A generic member.
        (
            "type Mapper = trait { fn apply<U>(f: (Int): U): U }
impl Mapper for Int { fn apply<U>(f: (Int): U): U { f(this) } }
let x = 3.apply(n => \"n{n}\")
x",
            r#""n3""#,
        ),
    ]);
}

#[test]
fn a_trait_as_a_type() {
    values(&[
        // Any value whose type implements it, whose method is found when
        // the program runs.
        (
            "type Version = distinct String
impl ToString for Version { fn toString(): String { \"v{(this: String)}\" } }
fn show(x: ToString): String { \"<{x}>\" }
let x = [show(3), show(\"s\"), show(Version{ \"1\" })]
x",
            r#"["<3>", "<s>", "<v1>"]"#,
        ),
        // A trait as a bound keeps the caller's type.
        (
            "fn same<T: ToString>(x: T): T { x }
let x = same(3) + 1
x",
            "4",
        ),
        // `is` works on a value of any type.
        (
            "let a: Any = 3
let b: Any = [1]
let x = [a is ToString, b is ToString, a is Debug]
x",
            "[true, false, true]",
        ),
        (
            "let a: Any = 3
let x = if a is ToString { \"{a}\" } else { \"no\" }
x",
            r#""3""#,
        ),
    ]);
}

#[test]
fn an_impl_of_a_trait_for_a_type_that_holds_the_trait() {
    // `ToString` then refers to itself, through a list's items.
    values(&[(
        "impl<T: ToString> ToString for List<T> {
    fn toString(): String { let mut t = \"\"; for x in this { t := t + \"{x};\" }; t }
}
type Describe = trait { fn describe(): String }
impl Describe for ToString { fn describe(): String { \"text {this}\" } }
fn f(x: Describe): String { x.describe() }
fn show(x: ToString): String { \"{x}\" }
let v: Int | Bool = 3
let x = [\"{[1, [2, 3]]}\", f(1), f([1, 2]), show(v), show(2.5)]
x",
        r#"["1;2;3;;", "text 1", "text 1;2;", "3", "2.5"]"#,
    )]);
}

#[test]
fn enums_bounded_by_traits() {
    values(&[
        (
            "type Shape = enum trait {
    fn area(): Float
    fn describe(): String { \"area {this.area()}\" }
}
type Shape::Rectangle = { width: Float; height: Float }
type Shape::Circle = { radius: Float }
impl Shape for Shape::Rectangle { fn area(): Float { this.width * this.height } }
impl Shape for Shape::Circle {
    fn area(): Float { 3.0 * this.radius * this.radius }
    fn describe(): String { \"a circle\" }
}
let shapes: List<Shape> = [Shape::Rectangle{ width = 2.0; height = 3.0 }, Shape::Circle{ radius = 1.0 }]
let x = for s in shapes { [s.area(), s.describe()] }
x",
            r#"[[6.0, "area 6.0"], [3.0, "a circle"]]"#,
        ),
        // A named trait as the bound.
        (
            "type Named = trait { fn name(): String }
type Thing = enum Named
type Thing::A = Int
impl Named for Thing::A { fn name(): String { \"a\" } }
let t: Thing = Thing::A{ 1 }
let x = t.name()
x",
            r#""a""#,
        ),
        // An implicit enum whose trait has only defaults, as `Error` will.
        (
            "type Problem = enum implicit trait {
    fn message(): String { this.debugString() }
}
let x = Problem::NoPort{ reason = \"unset\" }.message()
x",
            r#""Problem::NoPort{{ reason = \"unset\" }}""#,
        ),
    ]);
}

#[test]
fn enums_keep_their_trait_bounds_type_arguments() {
    let source = "type Source<Item> = trait {
    fn first(): Item
    fn both(): List<Item> { [this.first(), this.first()] }
}
type E = enum Source<Int>
type E::A = Int
type E::B = Int
impl E for E::A { fn first(): Int { 1 } }
impl Source<Int> for E::B { fn first(): Int { 2 } }
";
    values(&[
        (
            &format!(
                "{source}let a: E = E::A{{ 1 }}\nlet b: E = E::B{{ 2 }}\n[typeof a.first(), a.first(), b.both(), E.first(b)]"
            ),
            "[Int, 1, [2, 2], 2]",
        ),
        (
            &format!(
                "{source}fn read(x: Source<Int>): Int {{ x.first() }}\nlet a: E = E::A{{ 1 }}\nread(a)"
            ),
            "1",
        ),
        (
            "type Echo<Item> = trait { fn echo(item: Item): Item { item } }
type E = enum implicit Echo<Int>
let x: E = E::A{ n = 1 }
[typeof x.echo(1), x.echo(2)]",
            "[Int, 2]",
        ),
        (
            "type Source<Item> = trait { fn first(): Item }
type E = enum Source<Int | String>
type E::A = Int
impl Source<Int> for E::A { fn first(): Int { 1 } }
let x: E = E::A{ 0 }
[typeof x.first(), x.first()]",
            "[Int | String, 1]",
        ),
    ]);
    let message = failure(
        r#"type Source<Item> = trait { fn first(): Item }
type E = enum Source<Int>
type E::A = Int
impl Source<String> for E::A { fn first(): String { "oops" } }
1"#,
    );
    assert!(message.contains("must implement `E`"), "{message}");
    assert!(message.contains("fn first(): Int"), "{message}");
    let message = failure(
        "type Source<Item> = trait { fn first(): Item }
type E = enum Source<Int>
type E::A = String
impl<T> Source<T> for T { fn first(): T { this } }
1",
    );
    assert!(message.contains("must implement `E`"), "{message}");
}

#[test]
fn the_prelude() {
    values(&[
        // `ToString` for strings, numbers and booleans.
        (
            "let x = [\"s\".toString(), 3.toString(), 1.5.toString(), true.toString()]\nx",
            r#"["s", "3", "1.5", "true"]"#,
        ),
        // Every value's debug form, as `gcsl2 run` prints it.
        (
            "let x = [{ a = [1, \"b\"] }.debugString(), \"s\".debugString()]\nx",
            r#"["{{ a = [1, \"b\"] }}", "\"s\""]"#,
        ),
        // A file's own name hides the prelude's.
        ("type ToString = Int\nlet x: ToString = 3\nx", "3"),
    ]);
}

#[test]
fn interpolation_goes_through_to_string() {
    values(&[
        (
            "type Point = { x: Int; y: Int }
impl ToString for Point { fn toString(): String { \"({this.x}, {this.y})\" } }
let p: Point = { x = 1; y = 2 }
let x = \"at {p}\"
x",
            r#""at (1, 2)""#,
        ),
        // A distinct type's own `impl` is the more specific.
        (
            "type Version = distinct String
impl ToString for Version { fn toString(): String { \"v{(this: String)}\" } }
let x = \"{Version{ \"1\" }}\"
x",
            r#""v1""#,
        ),
        // One without an `impl` of its own has its payload's text.
        ("type Id = distinct Int\nlet x = \"{Id{ 3 }}\"\nx", r#""3""#),
    ]);
}

#[test]
fn fields_win_over_methods_after_a_dot() {
    values(&[
        // An object without the field finds the method.
        (
            "impl { [Any]: Any } { fn size(): String { \"method\" } }
let o = { size2 = 1 }
let x = [o.size(), o[\"size2\"]]
x",
            r#"["method", 1]"#,
        ),
        // One with it reads the field, with no warning, and reaches the
        // method through its type.
        (
            "impl { [Any]: Any } { fn size(): String { \"method\" } }
o = { size = 1 }
x = [o.size, o[\"size\"], Object.size(o)]",
            r#"{ o = { size = 1 }; x = [1, 1, "method"] }"#,
        ),
        // So does a file's top level.
        (
            "impl { [Any]: Any } { fn size(): String { \"method\" } }
size = 1",
            "{ size = 1 }",
        ),
    ]);
}

#[test]
fn methods_called_with_a_question_dot_or_first_used_in_a_loop() {
    values(&[
        // `a?.m()` calls `m` unless `a` is `none`.
        (
            "impl Int { fn twice(): Int { this * 2 } }
let a: Int? = 3
let b: Int? = none
let x = [a?.twice(), b?.twice()]
x",
            "[6, none]",
        ),
        // A method first used in a loop's body, which is checked more than
        // once.
        (
            "let mut t = \"\"\nfor i in 0..3 { t := t + [i].debugString() + i.toString() }\nt",
            r#""[0]0[1]1[2]2""#,
        ),
    ]);
}

#[test]
fn a_function_in_an_object_is_still_a_field() {
    values(&[(
        "let o = { x = 2; fn twice() { this.x * 2 } }\nlet y = o.twice()\ny",
        "4",
    )]);
}

#[test]
fn a_method_found_while_the_program_runs_checks_a_parameter_that_mentions_this() {
    let merge = "type Merge = trait { fn merge(other: This?): This }
type Version = distinct String
impl Merge for Int { fn merge(other: This?): This { other ?? this } }
impl Merge for Version { fn merge(_other: This?): This { this } }
fn both<T: Merge>(a: T, b: T?): T { a.merge(b) }
";
    values(&[(
        &format!("{merge}let x = [both(1, 2), both(1, none)]\nx"),
        "[2, 1]",
    )]);
    let rendered = failure(&format!("{merge}both(1, Version{{ \"x\" }})"));
    assert!(
        rendered.starts_with("error: `Merge.merge` was given a value of another type"),
        "{rendered}"
    );
}

#[test]
fn a_method_found_while_the_program_runs_checks_this() {
    let rendered = failure(&format!(
        "{ORDERED}type Version = distinct String
impl Ordered for Version {{ fn compare(_other: This): Int {{ 0 }} }}
fn biggest<T: Ordered>(a: T, b: T): T {{ a.max(b) }}
biggest(1, Version{{ \"x\" }})"
    ));
    assert!(
        rendered.starts_with("error: `Ordered.max` was given a value of another type"),
        "{rendered}"
    );
}

/// A trait whose parameter its members only give out, and one whose
/// parameter they take in, with `impl`s for distinct types.
const GENERIC: &str = "type Source<Item> = trait {
    fn first(): Item
    fn both(): [Item, Item] { [this.first(), this.first()] }
}
type Sink<Item> = trait { fn put(item: Item): String }
type Box = distinct { value: Int }
type Words = distinct { words: List<String> }
type Pair<T> = distinct { a: T; b: T }
impl Source<Int> for Box { fn first(): Int { this.value } }
impl Source<String> for Words { fn first(): String { this.words[0] } }
impl<T> Source<T> for Pair<T> { fn first(): T { this.a } }
impl Sink<Int> for Box { fn put(item: Int): String { \"an Int, {item}\" } }
impl Sink<String> for Box { fn put(item: String): String { \"a String, {item}\" } }
fn box(): Box { Box{ value = 3 } }
fn words(): Words { Words{ words = [\"w\"] } }
";

#[test]
fn an_impl_parameter_supplied_by_the_call_is_inferred_from_its_arguments() {
    let echo = "type Echo<Item> = trait {
    fn echo(item: Item): Item
    fn also(item: Item): Item { this.echo(item) }
}
type Box = distinct Int
impl<U> Echo<U> for Box { fn echo(item: U): U { item } }
let box = Box{ 1 }
";
    values(&[
        (
            r#"typeof [1, 2].add(["x", true])"#,
            r#"List<1 | 2 | "x" | true>"#,
        ),
        (
            r#"let append = [1].add
append(["x"])"#,
            r#"[1, "x"]"#,
        ),
        (
            &format!(r#"{echo}[typeof box.echo("hello"), typeof box.also(3), box.echo("ok")]"#),
            r#"["hello", 3, "ok"]"#,
        ),
        (
            &format!(
                "{echo}let maybe: Box? = box\n[typeof Box.echo(box, 5), typeof maybe?.echo(6)]"
            ),
            "[5, 6 | None]",
        ),
        ("fn list() { [1] }\ntypeof list().add([2])", "List<1 | 2>"),
        (
            &format!(
                r#"{echo}let s: Echo<String> = box
typeof s.echo("hello")"#
            ),
            "String",
        ),
    ]);
}

#[test]
fn an_impl_argument_bound_uses_the_receivers_type_arguments() {
    let echo = "type Echo<Item> = trait { fn echo(item: Item): Item }
type Box<T> = distinct { value: T }
impl<T, U: T> Echo<U> for Box<T> { fn echo(item: U): U { item } }
let box = Box<Int>{ value = 1 }
";
    assert_eq!(value(&format!("{echo}typeof box.echo(3)")), "3");
    let message = failure(&format!(r#"{echo}box.echo("bad")"#));
    assert!(message.contains("must fit inside `Int`"), "{message}");
}

#[test]
fn a_trait_with_type_parameters() {
    values(&[
        // A member's type, and a default method's, with the argument an
        // `impl` gives.
        (&format!("{GENERIC}box().first() + 1"), "4"),
        (&format!("{GENERIC}box().both()"), "[3, 3]"),
        (&format!("{GENERIC}words().both()"), "[\"w\", \"w\"]"),
        // An `impl` whose type parameter its type fixes.
        (
            &format!("{GENERIC}let p = Pair<Bool>{{ a = true; b = false }}\np.both()"),
            "[true, true]",
        ),
        // Through a bound, and through the trait as a type.
        (
            &format!(
                "{GENERIC}fn twice<T: Source<Int>>(s: T): Int {{ s.first() * 2 }}\ntwice(box())"
            ),
            "6",
        ),
        (
            &format!(
                "{GENERIC}fn f(s: Source<Int>): Int {{ s.first() }}\nf(Pair<Int>{{ a = 7; b = 8 }})"
            ),
            "7",
        ),
    ]);
}

#[test]
fn a_trait_parameter_only_given_out_takes_a_wider_type() {
    values(&[
        // `Item` is given out, so a `Source<Int>` is a `Source<Int | String>`,
        // found while the program runs among both `impl`s.
        (
            &format!(
                "{GENERIC}fn f(s: Source<Int | String>): Int | String {{ s.first() }}\n[f(box()), f(words())]"
            ),
            "[3, \"w\"]",
        ),
        // And one trait's use fits another's with a wider argument.
        (
            &format!(
                "{GENERIC}fn g<T>(s: Source<T>): Source<T | None> {{ s }}\nfn h(s: Source<Int?>): Int? {{ s.first() }}\nh(g(box()))"
            ),
            "3",
        ),
    ]);
}

#[test]
fn a_call_infers_a_trait_argument_through_an_impl() {
    values(&[
        (
            &format!(
                "{GENERIC}fn take<T>(s: Source<T>): T {{ s.first() }}\nlet n: Int = take(box())\nn"
            ),
            "3",
        ),
        (
            &format!(
                "{GENERIC}fn take<T>(s: Source<T>): T {{ s.first() }}\nlet s: String = take(words())\ns"
            ),
            "\"w\"",
        ),
        (
            &format!(
                "{GENERIC}fn take<T>(s: Source<T>): T {{ s.first() }}\nlet b: Bool = take(Pair<Bool>{{ a = true; b = true }})\nb"
            ),
            "true",
        ),
    ]);
}

#[test]
fn trait_inference_considers_every_member_of_a_wide_union_or_bound() {
    use std::fmt::Write;

    let mut source = String::from(
        "type Source<Item> = trait { fn first(): Item }
type Box<T> = distinct { value: T }
impl<T> Source<T> for Box<T> { fn first(): T { this.value } }
fn read<T>(source: Source<T>): T { source.first() }
",
    );
    // A chain of groups keeps the first alternatives behind several
    // aliases. The last alternative cannot stand in for any of them.
    for group in 0..16 {
        write!(source, "type Cases{group} = ").unwrap();
        if group > 0 {
            write!(source, "Cases{} | ", group - 1).unwrap();
        }
        let start = 16 * group + 1;
        let cases: Vec<_> = (start..start + 16).map(|n| format!("Box<{n}>")).collect();
        writeln!(source, "{}", cases.join(" | ")).unwrap();
    }
    source.push_str(
        "fn direct(x: Cases15) { read(x) }
fn through<T: Cases15>(x: T) { read(x) }
let one = Box<1>{ value = 1 }
let t = typeof direct(one)
let bounded = typeof through(one)
[direct(one), through(one), 1 is t, 129 is t, 256 is t, 257 is t, t == bounded]",
    );
    assert_eq!(value(&source), "[1, 1, true, true, true, false, true]");
}

#[test]
fn trait_inference_keeps_a_type_parameters_own_trait_arguments() {
    assert_eq!(
        value(
            "type Source<Item> = trait { fn first(): Item }
impl Source<Int> for Int { fn first(): Int { this } }
fn read<T>(source: Source<T>): T { source.first() }
fn through<T: Source<T>>(x: T): T { read(x) }
through(7)"
        ),
        "7"
    );
}

#[test]
fn impls_that_differ_in_an_input_are_chosen_by_the_argument() {
    values(&[
        (&format!("{GENERIC}box().put(1)"), "\"an Int, 1\""),
        (&format!("{GENERIC}box().put(\"x\")"), "\"a String, x\""),
        (&format!("{GENERIC}box().put(item = 2)"), "\"an Int, 2\""),
        // An argument that can be either is chosen while the program runs.
        (
            &format!(
                "{GENERIC}fn pick(flag: Bool): Int | String {{ if flag {{ 1 }} else {{ \"s\" }} }}\n[box().put(pick(true)), box().put(pick(false))]"
            ),
            "[\"an Int, 1\", \"a String, s\"]",
        ),
        // A `Sink<Int>` has only the one that takes an `Int`.
        (
            &format!("{GENERIC}fn f(s: Sink<Int>): String {{ s.put(5) }}\nf(box())"),
            "\"an Int, 5\"",
        ),
    ]);
}

#[test]
fn the_value_chooses_its_type_s_impls_then_the_argument_chooses_among_them() {
    let sinks = "type Sink<Item> = trait { fn put(item: Item): String }
type Box = distinct Int
type Other = distinct String
impl Sink<Int> for Box { fn put(_item: Int): String { \"box int\" } }
impl Sink<String> for Box { fn put(_item: String): String { \"box string\" } }
impl Sink<Int | Bool> for Other { fn put(_item: Int | Bool): String { \"other\" } }
fn f(flag: Bool): Box | Other { if flag { Box{ 1 } } else { Other{ \"x\" } } }
";
    values(&[(
        &format!("{sinks}[f(true).put(1), f(false).put(1), Box{{ 2 }}.put(\"s\")]"),
        "[\"box int\", \"other\", \"box string\"]",
    )]);
    // `Other` takes no `String`, and the value can be an `Other`.
    let rendered = failure(&format!("{sinks}f(true).put(\"s\")"));
    assert!(
        rendered.starts_with("error: no `impl` of `Sink.put` here takes a `String`"),
        "{rendered}"
    );
}

#[test]
fn an_input_of_a_distinct_type_is_more_specific_than_its_payloads() {
    let scale = "type Scale<Other, Result> = trait { fn scale(other: Other): Result }
type Duration = distinct Int
impl Scale<Int, Duration> for Duration { fn scale(other: Int): Duration { Duration{ this * other } } }
impl Scale<Duration, Int> for Duration { fn scale(other: Duration): Int { this * other } }
fn either(flag: Bool): Int | Duration { if flag { 2 } else { Duration{ 5 } } }
let d = Duration{ 3 }
";
    values(&[
        (&format!("{scale}d.scale(2)"), "Duration{ 6 }"),
        (&format!("{scale}d.scale(d)"), "9"),
        (&format!("{scale}d.scale(either(true))"), "Duration{ 6 }"),
        (&format!("{scale}d.scale(either(false))"), "15"),
    ]);
}

#[test]
fn an_impl_for_a_type_that_refers_to_its_trait_with_the_same_arguments() {
    values(&[(
        "type A<T> = trait { fn a(): T }
type Node<T> = distinct { value: T; next: A<T>? }
impl<T> A<T> for Node<T> { fn a(): T { this.value } }
fn f(x: A<Int>): Int { x.a() }
let n = Node<Int>{ value = 1; next = Node<Int>{ value = 2; next = none } }
[f(n), n.a()]",
        "[1, 1]",
    )]);
}

/// A type parameter bounded by a trait whose arguments name it, as `T:
/// Plus<T, T>`: its meaning is worked out without following the bound back
/// into itself, and a call inside the generic function chooses by the
/// values of the object and the argument while the program runs.
#[test]
fn a_type_parameter_bounded_by_a_trait_that_names_it() {
    values(&[(
        "type Plus<Other, Result> = trait { fn plus(other: Other): Result }
impl Plus<Int, Int> for Int { fn plus(other: Int): Int { this + other } }
impl Plus<Float, Float> for Int { fn plus(other: Float): Float { this + other } }
impl Plus<String, String> for String { fn plus(other: String): String { this + other } }
fn sum<T: Plus<T, T>>(a: T, b: T): T { a.plus(b) }
[sum(1, 2), sum(\"x\", \"y\")]",
        "[3, \"xy\"]",
    )]);
}

#[test]
fn the_built_in_types_implement_the_behavior_traits() {
    values(&[
        (
            "[3.add(4), 3.add(1.5), 2.5.add(1), \"a\".add(\"b\")]",
            "[7, 4.5, 3.5, \"ab\"]",
        ),
        ("[1].add([\"x\"])", "[1, \"x\"]"),
        (
            "[7.subtract(2), 3.multiply(2.0), 7.divide(2), 7.floorDivide(2), 7.remainder(3), 2.power(10), 2.0.power(2)]",
            "[5, 6.0, 3.5, 3, 1, 1024, 4.0]",
        ),
        (
            "[5.negate(), true.invert(), true.both(false), false.either(true)]",
            "[-5, false, false, true]",
        ),
        (
            "[3.compare(3.0), \"a\".compare(\"b\"), [1, 2].compare([1, 3]), [1, 2].compare([1]), [[1], [2]].compare([[1], [2]])]",
            "[0, -1, -1, 1, 0]",
        ),
        (
            "let r = 1..5\n[\"hello\".contains(\"ell\"), r.contains(4), r.contains(5), (1..=5).contains(5)]",
            "[true, true, false, true]",
        ),
        ("[[10, 20].at(1), \"abc\".at(0)]", "[20, \"a\"]"),
        ("[10, 20, 30].at(1..3)", "[20, 30]"),
    ]);
}

#[test]
fn a_bound_on_a_behavior_trait_takes_the_built_in_types() {
    values(&[
        (
            "fn sum<T: Add<T, T>>(a: T, b: T): T { a.add(b) }\n[sum(1, 2), sum(\"x\", \"y\"), sum(1.5, 2.0), sum([1], [2])]",
            "[3, \"xy\", 3.5, [1, 2]]",
        ),
        (
            "fn big<T: Comparable>(a: T, b: T): T { if a.compare(b) > 0 { a } else { b } }\n[big(1, 2), big(\"z\", \"a\"), big([1, 2], [1, 1])]",
            "[2, \"z\", [1, 2]]",
        ),
    ]);
}

const DURATION: &str = "type Duration = distinct Int
impl Multiply<Int, Duration> for Duration { fn multiply(other: Int): Duration { Duration{ (this: Int) * other } } }
impl Multiply<Duration, Int> for Duration { fn multiply(other: Duration): Int { (this: Int) * other } }
impl Add<Duration, Duration> for Duration { fn add(other: Duration): Duration { Duration{ (this: Int) + other } } }
impl Negate<Duration> for Duration { fn negate(): Duration { Duration{ -(this: Int) } } }
fn pick(flag: Bool): Int | Duration { if flag { 2 } else { Duration{ 5 } } }
";

#[test]
fn operators_go_through_their_traits_for_a_type_with_its_own_impl() {
    values(&[
        (
            &format!("{DURATION}let d = Duration{{ 3 }}\n[d * 2, d + d, -d]"),
            "[Duration{ 6 }, Duration{ 6 }, Duration{ -3 }]",
        ),
        // The right operand's type chooses, while the program runs if it
        // can be either.
        (
            &format!("{DURATION}let d = Duration{{ 3 }}\n[d * d, d * pick(true), d * pick(false)]"),
            "[9, Duration{ 6 }, 15]",
        ),
        // A compound assignment goes through the same trait.
        (
            &format!("{DURATION}let mut total = Duration{{ 1 }}\ntotal += Duration{{ 3 }}\ntotal"),
            "Duration{ 4 }",
        ),
        // Without an `impl` of its own, a distinct type takes its payload's
        // arithmetic.
        (&format!("{DURATION}Duration{{ 2 }} - 1"), "1"),
    ]);
}

#[test]
fn operators_on_a_type_parameter_go_through_its_bound() {
    values(&[(
        &format!(
            "{DURATION}fn double<T: Add<T, T>>(x: T): T {{ x + x }}\n[double(4), double(\"ab\"), double(Duration{{ 3 }}) * 1]"
        ),
        "[8, \"abab\", Duration{ 6 }]",
    )]);
}

#[test]
fn orderings_go_through_comparable() {
    let version = "type Version = distinct String
impl Comparable for Version {
    fn compare(other: Version): Int { (this: String).len() - (other: String).len() }
}
fn biggest<T: Comparable>(a: T, b: T): T { if a > b { a } else { b } }
fn a(): Version { Version{ \"1.2\" } }
fn b(): Version { Version{ \"1.10\" } }
";
    values(&[
        // Lists, item by item.
        (
            "[[1, 2] < [1, 3], [2] > [1, 9], [[1], [2]] <= [[1], [2]], [1] < [1, 0]]",
            "[true, true, true, true]",
        ),
        // A distinct type's own `Comparable` wins over its payload's order.
        (
            &format!("{version}[a() < b(), b() < a(), Version{{ \"b\" }} < Version{{ \"a\" }}]"),
            "[true, false, false]",
        ),
        // A chain makes each comparison in turn.
        (
            &format!("{version}[a() < b() <= b(), b() < a() < b(), 1 < 2 < 3]"),
            "[true, false, true]",
        ),
        // Through a bound.
        (
            &format!("{version}[biggest(1, 5), biggest(\"z\", \"b\")]"),
            "[5, \"z\"]",
        ),
        (
            &format!("{version}[biggest(a(), b())]"),
            "[Version{ \"1.10\" }]",
        ),
        (&format!("{version}biggest([1], [0, 9])"), "[1]"),
    ]);
}

#[test]
fn in_goes_through_contains() {
    let bag = "type Bag = distinct List<Int>
impl Contains<Int> for Bag { fn contains(item: Int): Bool { (item * 2) in (this: List<Int>) } }
fn has<T: Contains<Int>>(xs: T, x: Int): Bool { x in xs }
";
    values(&[
        // A range, by its bounds.
        (
            "[3 in 1..5, 5 in 1..5, 5 in 1..=5, 0 not in 1..5]",
            "[true, false, true, true]",
        ),
        // A type of its own with its own `Contains`, before its payload's.
        (
            &format!("{bag}[2 in Bag{{ [4] }}, 4 in Bag{{ [4] }}, 2 not in Bag{{ [4] }}]"),
            "[true, false, false]",
        ),
        // Without one, a distinct type looks in its payload.
        (
            "type Path = distinct String\n\"a\" in Path{ \"abc\" }",
            "true",
        ),
        // Through a bound.
        (
            &format!("{bag}[has(1..3, 2), has(Bag{{ [2] }}, 1)]"),
            "[true, true]",
        ),
    ]);
}

#[test]
fn indexing_goes_through_index() {
    let path = "type Path = distinct String
impl Index<Int, String> for Path { fn at(key: Int): String { \"part {key}\" } }
impl Index<Range, Path> for Path {
    fn at(key: Range): Path {
        let from = if key.hasStart() { key.start() } else { 0 }
        let to = if key.hasEnd() { \"{key.end()}\" } else { \"end\" }
        Path{ \"{from}..{to}\" }
    }
}
fn first<T: Index<Int, String>>(xs: T): String { xs[0] }
";
    values(&[
        // A distinct type's own `Index` takes over the brackets, and gets
        // a range with an end left out as it is written.
        (
            &format!(
                "{path}[Path{{ \"x\" }}[1], Path{{ \"x\" }}[1..], Path{{ \"x\" }}[..2], Path{{ \"x\" }}[0..3]]"
            ),
            "[\"part 1\", Path{ \"1..end\" }, Path{ \"0..2\" }, Path{ \"0..3\" }]",
        ),
        // Without one, a distinct type reads its payload.
        (
            "type Words = distinct List<String>\nWords{ [\"a\", \"b\"] }[1]",
            "\"b\"",
        ),
        // The built-in field lookup also waits for a distinct object's
        // own Index, even when the payload has the literal key.
        (
            "type Row = distinct { value: Int }
impl Index<String, Int> for Row { fn at(key: String): Int { key.len() } }
Row{ value = 1 }[\"value\"]",
            "5",
        ),
        // Through a bound.
        (
            &format!("{path}[first(Path{{ \"q\" }}), first([\"z\"])]"),
            "[\"part 0\", \"z\"]",
        ),
        ("[(1..3).hasStart(), (1..3).hasEnd()]", "[true, true]"),
    ]);
}

const ITERATORS: &str = "type Countdown = distinct Int
impl Iterator<Int> for Countdown {
    fn next(): [Int, Iterator<Int>]? { if (this: Int) <= 0 { none } else { [(this: Int), Countdown{ (this: Int) - 1 }] } }
}
type Deck = distinct { cards: List<String> }
impl Iterable<String> for Deck { fn iterate(): Iterator<String> { this.cards } }
type Naturals = distinct Int
impl Iterator<Int> for Naturals { fn next(): [Int, Iterator<Int>]? { [(this: Int), Naturals{ (this: Int) + 1 }] } }
fn total<T: Iterable<Int>>(xs: T): Int {
    let mut sum = 0
    for x in xs { sum += x }
    sum
}
fn three(): Countdown { Countdown{ 3 } }
fn deck(): Deck { Deck{ cards = [\"A\", \"K\"] } }
";

#[test]
fn for_goes_through_iterable() {
    values(&[
        // An iterator, an item at a time, with positions and a filter.
        (
            &format!("{ITERATORS}for x in three() {{ x * 10 }}"),
            "[30, 20, 10]",
        ),
        (
            &format!("{ITERATORS}for i, card in deck() {{ \"{{i}}:{{card}}\" }}"),
            "[\"0:A\", \"1:K\"]",
        ),
        (
            &format!("{ITERATORS}for x in three() if x != 1 {{ x }}"),
            "[3, 2]",
        ),
        // An endless one, left by `return`.
        (
            &format!(
                "{ITERATORS}fn over(limit: Int): Int {{\n    let all = Naturals{{ 0 }}\n    for n in all {{ if n > limit {{ return n }} }}\n    -1\n}}\nover(5)"
            ),
            "6",
        ),
        // Through a bound, and through the trait, built-in types too.
        (
            &format!("{ITERATORS}[total(three()), total([1, 2, 3]), total(1..4)]"),
            "[6, 6, 6]",
        ),
        (
            "fn collect(items: Iterable<Any>): List<Any> { for item in items { item } }\n[collect(1..3), collect(\"ab\"), collect([true])]",
            "[[1, 2], [\"a\", \"b\"], [true]]",
        ),
        // Every iterable answers `in`.
        (
            &format!("{ITERATORS}[2 in three(), 9 in three(), \"K\" in deck()]"),
            "[true, false, true]",
        ),
        // A spread into a list.
        (&format!("{ITERATORS}[0, ...three(), 9]"), "[0, 3, 2, 1, 9]"),
        ("[...\"ab\"]", "[\"a\", \"b\"]"),
        // The built-in types are iterators, giving the rest of themselves.
        (
            "[[1, 2].next(), (1..3).next(), \"ab\".next(), [].next()]",
            "[[1, [2]], [1, 2..3], [\"a\", \"b\"], none]",
        ),
    ]);
}

#[test]
fn for_over_a_stream_pulls_in_order() {
    let mut sources = SourceMap::new();
    let outcome = run(
        &mut sources,
        "input",
        "type Ticks = distinct Int
impl Stream<Int> for Ticks { fn next() -> Int? { print(\"tick\"); (this: Int) } }
let ticks = Ticks{ 7 }
print(\"before\")
for t in ticks { print(\"got {t}\"); break }
print(\"after\")
1",
    );
    assert!(
        outcome.diagnostics.is_empty(),
        "{}",
        render(&outcome.diagnostics, &sources, Color::Never)
    );
    assert_eq!(outcome.stdout, "before\ntick\ngot 7\nafter\n");
}

#[test]
fn equality_goes_through_equatable() {
    let version = "type Version = distinct String
impl Equatable for Version {
    fn equalBy(): Any { (this: String).replace(\".0\", \"\") }
}
fn a(): Version { Version{ \"1.0\" } }
fn b(): Version { Version{ \"1\" } }
";
    values(&[
        (
            &format!("{version}[a() == b(), a() != b(), Version{{ \"2\" }} == b()]"),
            "[true, false, false]",
        ),
        // Inside lists and objects, and through `Any`.
        (
            &format!("{version}[[a()] == [b()], {{ v = a() }} == {{ v = b() }}]"),
            "[true, true]",
        ),
        (&format!("{version}let x: Any = a()\nx == b()"), "true"),
        // `in` on a list.
        (
            &format!("{version}[b() in [a()], Version{{ \"3\" }} in [a(), b()]]"),
            "[true, false]",
        ),
        // Other values compare as they always do.
        (
            &format!("{version}[\"x\" == \"x\", [1] == [1], 1 == 1.0]"),
            "[true, true, true]",
        ),
    ]);
}

#[test]
fn a_types_own_debug_form_is_used_inside_values() {
    let version = "type Version = distinct String
impl Debug for Version { fn debugString(): String { \"v{(this: String)}\" } }
fn v(): Version { Version{ \"1.2\" } }
";
    values(&[
        (&format!("{version}[v()].debugString()"), "\"[v1.2]\""),
        (
            &format!("{version}{{ version = v(); name = \"zlib\" }}.debugString()"),
            "\"{{ version = v1.2; name = \\\"zlib\\\" }}\"",
        ),
        (
            &format!("{version}let x: Any = [v(), 3]\nx.debugString()"),
            "\"[v1.2, 3]\"",
        ),
    ]);
    // `print`, and an assertion's report.
    let mut sources = SourceMap::new();
    let outcome = run(&mut sources, "input", &format!("{version}print([v()])\n1"));
    assert_eq!(outcome.stdout, "[v1.2]\n");
    let rendered = failure(&format!("{version}assert [v()] == [Version{{ \"1.3\" }}]"));
    assert!(rendered.contains("[v()] is [v1.2]"), "{rendered}");
}

#[test]
fn a_value_narrowed_from_any_keeps_its_types_methods() {
    // `Version` sits inside `String`, but its value is narrowed to what
    // the test names as it is written, and its `toString()` is chosen by
    // its mark while the program runs.
    let types = "type Version = distinct String
impl ToString for Version { fn toString(): String { \"v{(this: String)}\" } }
type Outer = distinct Version
type Own = distinct Version
impl ToString for Own { fn toString(): String { \"own\" } }
fn trait(value: Any): Any { if value is ToString { value.toString() } else { \"no\" } }
fn union(value: Any): Any { if value is Version | Int { value.toString() } else { \"no\" } }
fn traitArm(value: Any): Any { match value { ToString => value.toString(); else => \"no\" } }
fn unionArm(value: Any): Any { match value { Version | Int => value.toString(); else => \"no\" } }
fn generic<T>(value: T): Any { if value is ToString { value.toString() } else { \"no\" } }
";
    let v = "let v = Version{ \"1.2\" }\n";
    values(&[
        (
            &format!("{types}{v}[trait(v), union(v), traitArm(v), unionArm(v), generic(v)]"),
            "[\"v1.2\", \"v1.2\", \"v1.2\", \"v1.2\", \"v1.2\"]",
        ),
        // A distinct type over `Version` has its methods, unless it has
        // its own.
        (
            &format!("{types}{v}[trait(Outer{{ v }}), unionArm(Outer{{ v }}), trait(Own{{ v }})]"),
            "[\"v1.2\", \"v1.2\", \"own\"]",
        ),
        // Other values are as they were.
        (
            &format!("{types}[trait(3), union(3), trait(\"s\"), trait([1]), traitArm(2.5)]"),
            "[\"3\", \"3\", \"s\", \"no\", \"2.5\"]",
        ),
    ]);
}

#[test]
fn narrowing_to_a_built_in_type_converts_the_value() {
    // As a parameter of the type converts its argument: narrowed to
    // `String`, a `Version` is a plain string, with `String`'s methods.
    // Narrowed to `Version` or to a trait it keeps its mark; to a union of
    // both, it keeps it if it carries one the union names.
    let types = "type Version = distinct String
impl ToString for Version { fn toString(): String { \"v{(this: String)}\" } }
type Path = distinct String
type Outer = distinct Version
fn string(value: Any): Any { if value is String { [value, value.toString()] } else { \"no\" } }
fn arm(value: Any): Any { match value { String => [value, value.toString()]; else => \"no\" } }
fn version(value: Any): Any { if value is Version { [value, value.toString()] } else { \"no\" } }
fn trait(value: Any): Any { if value is ToString { [value, value.toString()] } else { \"no\" } }
fn union(value: Any): Any { if value is String | Version { [value, value.toString()] } else { \"no\" } }
fn generic<T>(value: T): Any { if value is String { [value, value.toString()] } else { \"no\" } }
let v = Version{ \"1.2\" }
";
    values(&[
        (
            &format!("{types}[string(v), arm(v), generic(v), string(\"s\")]"),
            "[[\"1.2\", \"1.2\"], [\"1.2\", \"1.2\"], [\"1.2\", \"1.2\"], [\"s\", \"s\"]]",
        ),
        (
            &format!("{types}[version(v), trait(v)]"),
            "[[Version{ \"1.2\" }, \"v1.2\"], [Version{ \"1.2\" }, \"v1.2\"]]",
        ),
        (
            &format!(
                "{types}[union(v), union(Outer{{ v }}), union(Path{{ \"p\" }}), union(\"s\")]"
            ),
            "[[Version{ \"1.2\" }, \"v1.2\"], [Outer{ Version{ \"1.2\" } }, \"v1.2\"], [\"p\", \"p\"], [\"s\", \"s\"]]",
        ),
    ]);
}

#[test]
fn print_shows_a_types_own_to_string_and_otherwise_its_debug() {
    let mut sources = SourceMap::new();
    let outcome = run(
        &mut sources,
        "input",
        "type Money = distinct Int
impl Debug for Money { fn debugString(): String { \"${(this: Int)}\" } }
type Version = distinct String
impl ToString for Version { fn toString(): String { \"v{(this: String)}\" } }
type Plain = distinct Int
type Shape = enum Int
type Shape::Dot = Int
impl ToString for Shape { fn toString(): String { \"a shape\" } }
type Outer = distinct Version
let m = Money{ 3 }
let held: Any = m
let version: Any = Version{ \"1.2\" }
print(m)
print(held)
print([m])
print(Version{ \"1.2\" })
print(version)
print(Plain{ 4 })
print(Shape::Dot{ 5 })
print(Outer{ Version{ \"2\" } })
print(\"text\")
print(7)
print(2.5)
print(true)
try { throw \"boom\" } catch error { else => print(error) }
eprint(m)
1",
    );
    assert!(
        outcome.diagnostics.is_empty(),
        "{}",
        render(&outcome.diagnostics, &sources, Color::Never)
    );
    // A distinct type over `Int` has `Int`'s `ToString` only through its
    // payload, so `Money` is shown by its own `Debug`, held as `Any` too;
    // `Plain`, with neither, by the language's form; `Outer` too, though
    // its payload has one of its own. An `impl` for an enum is its
    // members' own. A thrown message is shown as its message.
    assert_eq!(
        outcome.stdout,
        "$3\n$3\n[$3]\nv1.2\nv1.2\nPlain{ 4 }\na shape\nOuter{ Version{ \"2\" } }\ntext\n7\n2.5\ntrue\nboom\n"
    );
    assert_eq!(outcome.stderr, "$3\n");
    // A program with no `ToString` of its own.
    let outcome = run(
        &mut sources,
        "input",
        "type Plain = distinct Int\nlet held: Any = Plain{ 4 }\nprint(Plain{ 4 })\nprint(held)\nprint(4)\n1",
    );
    assert_eq!(outcome.stdout, "Plain{ 4 }\nPlain{ 4 }\n4\n");
}

#[test]
fn and_or_and_not_for_a_type_other_than_bool() {
    values(&[(
        "type Flags = distinct Int
impl And<Flags, Flags> for Flags { fn both(other: Flags): Flags { Flags{ (this: Int) * other } } }
impl Or<Flags, Flags> for Flags { fn either(other: Flags): Flags { Flags{ (this: Int) + other } } }
impl Not<Flags> for Flags { fn invert(): Flags { Flags{ 1 - this } } }
[Flags{ 1 } and Flags{ 0 }, Flags{ 1 } or Flags{ 1 }, not Flags{ 1 }]",
        "[Flags{ 0 }, Flags{ 2 }, Flags{ 0 }]",
    )]);
}

#[test]
fn this_in_an_impl_for_a_distinct_type_fits_the_type() {
    values(&[(
        "type Same = trait { fn same(): Version }\ntype Version = distinct String\nimpl Same for Version { fn same(): Version { this } }\nVersion{ \"1\" }.same()",
        "Version{ \"1\" }",
    )]);
}

const DESCRIBE: &str = "type Describe = trait { fn describe(): String }
default impl Describe for Any { fn describe(): String { \"a value\" } }
impl Describe for Int { fn describe(): String { \"an Int\" } }
fn either(flag: Bool): Int | String { if flag { 1 } else { \"s\" } }
";

#[test]
fn an_ordinary_impl_wins_over_a_default_one() {
    values(&[
        (&format!("{DESCRIBE}1.describe()"), "\"an Int\""),
        (&format!("{DESCRIBE}\"s\".describe()"), "\"a value\""),
        // Found while the program runs: the ordinary one first.
        (
            &format!("{DESCRIBE}[either(true).describe(), either(false).describe()]"),
            "[\"an Int\", \"a value\"]",
        ),
        (
            &format!("{DESCRIBE}fn f(x: Describe): String {{ x.describe() }}\n[f(1), f([1])]"),
            "[\"an Int\", \"a value\"]",
        ),
    ]);
}

#[test]
fn impls_can_differ_on_a_required_literal_key() {
    let source = r#"type Describe = trait { fn describe(): String }
impl Describe for { [1]: Int } { fn describe(): String { "int" } }
impl Describe for { [1]: String } { fn describe(): String { "string" } }
fn describe(x: Describe) { x.describe() }
let a = { [1] = 1; more = abort "unused" }
let b = { [1] = "hi"; more = abort "unused" }
[a.describe(), b.describe(), describe(a), describe(b)]"#;
    for key in ["tag", "[1]", "[true]", "[none]"] {
        let text = source.replace("[1]", key);
        for program in [
            &text,
            &text.replace("impl Describe", "default impl Describe"),
        ] {
            assert_eq!(value(program), r#"["int", "string", "int", "string"]"#);
        }
    }
    // Both keys must match for these two receivers. The first agrees.
    let paired = r#"type Describe = trait { fn describe(): String }
impl Describe for { [1]: Int; [2]: Int } { fn describe(): String { "int" } }
impl Describe for { [1]: Int; [2]: String } { fn describe(): String { "string" } }
fn describe(x: Describe) { x.describe() }
[describe({ [1] = 3; [2] = 4 }), describe({ [1] = 3; [2] = "x" })]"#;
    assert_eq!(value(paired), r#"["int", "string"]"#);
    let fallback = r#"type Describe = trait { fn describe(): String }
default impl Describe for Any { fn describe(): String { "other" } }
impl Describe for { [1]: Int } { fn describe(): String { "int" } }
impl Describe for { [1]: Float } { fn describe(): String { "float" } }
fn describe(x: Describe) { x.describe() }
[describe({ [1] = 1 }), describe({ [1] = 1.0; spare = abort "unused" }), describe({ [1] = "x" }), describe({ [2] = 1 })]"#;
    assert_eq!(value(fallback), r#"["int", "float", "other", "other"]"#);
    let used = r#"type Describe = trait { fn describe(): String }
impl Describe for { [1]: Int } { fn describe(): String { "int" } }
impl Describe for { [1]: String } { fn describe(): String { "string" } }
fn describe(x: Describe) { x.describe() }
describe({ [1] = abort "used" })"#;
    assert!(failure(used).contains("error: used"));

    for other in ["[2]: String", "[1]: Int | String", "[1]: 1"] {
        let message = failure(&format!(
            "type D = trait {{ fn d(): Int }}
impl D for {{ [1]: Int }} {{ fn d(): Int {{ 1 }} }}
impl D for {{ {other} }} {{ fn d(): Int {{ 2 }} }}
1"
        ));
        assert!(
            message.contains("apply to some of the same values"),
            "{message}"
        );
    }
}

#[test]
fn recursive_impl_receivers_and_inputs_still_compare_their_other_fields() {
    let declarations = "type A = { next: A?; tag: Int }
type B = { next: B?; tag: String }";
    let receivers = "type D = trait { fn d(): Int }
impl D for A { fn d(): Int { 1 } }
impl D for B { fn d(): Int { 2 } }";
    let calls = r#"[{ tag = 5; next = none }.d(), { tag = "test"; next = none }.d()]"#;
    let source = format!("{declarations}\n{receivers}\n{calls}");
    assert_eq!(value(&source), "[1, 2]");
    assert_eq!(value(&source.replace("impl D", "default impl D")), "[1, 2]");
    let required = declarations.replace('?', "");
    assert_eq!(value(&format!("{required}\n{receivers}\n1")), "1");
    let overlap = declarations.replace("tag: String", "other: String");
    let error = failure(&format!("{overlap}\n{receivers}\n1"));
    assert!(
        error.contains("apply to some of the same values"),
        "{error}"
    );

    let inputs = r#"type Sink<Item> = trait { fn put(item: Item): Int }
type Box = distinct Int
impl Sink<A> for Box { fn put(_item: A): Int { 1 } }
impl Sink<B> for Box { fn put(_item: B): Int { 2 } }
[Box{ 0 }.put({ tag = 3; next = none }), Box{ 1 }.put({ tag = "ok"; next = none })]"#;
    assert_eq!(value(&format!("{declarations}\n{inputs}")), "[1, 2]");
}

#[test]
fn two_default_impls_can_overlap_where_an_ordinary_one_covers_them() {
    values(&[
        (
            "type Describe = trait { fn describe(): String }
default impl Describe for Any { fn describe(): String { \"a value\" } }
default impl Describe for List<Any> { fn describe(): String { \"a list\" } }
impl Describe for List<Any> { fn describe(): String { \"mine\" } }
[1].describe()",
            "\"mine\"",
        ),
        (
            "type Describe = trait { fn describe(): String }
default impl Describe for { a: Int } { fn describe(): String { \"a\" } }
default impl Describe for { b: Int } { fn describe(): String { \"b\" } }
impl Describe for { a: Int; b: Int } { fn describe(): String { \"both\" } }
[{ a = 1 }.describe(), { b = 1 }.describe(), { a = 1; b = 2 }.describe()]",
            "[\"a\", \"b\", \"both\"]",
        ),
    ]);
}

#[test]
fn a_distinct_type_can_give_its_own_debug_form() {
    let version = "type Version = distinct String
impl Debug for Version { fn debugString(): String { \"v{this}\" } }
fn either(flag: Bool): Int | Version { if flag { 1 } else { Version{ \"2\" } } }
";
    values(&[
        (
            &format!("{version}Version{{ \"1\" }}.debugString()"),
            "\"v1\"",
        ),
        // Every other value keeps the language's form.
        (&format!("{version}3.debugString()"), "\"3\""),
        (
            &format!("{version}[either(false).debugString(), either(true).debugString()]"),
            "[\"v2\", \"1\"]",
        ),
        // So does a member of an enum.
        (
            "type Shape = enum {}\ntype Shape::Dot = {}\nimpl Debug for Shape::Dot { fn debugString(): String { \"•\" } }\nShape::Dot{}.debugString()",
            "\"•\"",
        ),
    ]);
}

#[test]
fn a_loop_over_an_iterable_through_a_type_parameter_takes_its_item_type() {
    values(&[(
        "fn all<T>(xs: Iterable<T>): List<T> { for x in xs { x } }
fn pulled<T>(xs: Iterator<T>): List<T> { for x in xs { x } }
let a: List<Int> = all(1..3)
let b: List<String> = pulled(\"ab\")
[a, b]",
        r#"[[1, 2], ["a", "b"]]"#,
    )]);
}

/// The rendered diagnostics for `text`, which must run.
fn warnings(text: &str) -> String {
    let mut sources = SourceMap::new();
    let outcome = run(&mut sources, "input", text);
    assert!(outcome.value.is_some(), "`{text}` should run");
    render(&outcome.diagnostics, &sources, Color::Never)
}

const SHAPES: &str = "type Shape = trait {
    fn area(): Int
    fn double(): Int { this.area() * 2 }
    fn quadruple(): Int { this.double() * 2 }
}
type Square = distinct Int
impl Shape for Square { fn area(): Int { (this: Int) * (this: Int) } }
";

#[test]
fn a_call_through_a_trait_throws_what_its_impls_throw() {
    // No `impl` can throw, so neither can a call through the trait, nor a
    // default method that makes one.
    // So can a default method that calls another default.
    values(&[(
        &format!(
            "{SHAPES}fn area(s: Shape): Int throws Never {{ s.area() }}
fn double(s: Square): Int throws Never {{ s.double() }}
fn total<T: Shape>(s: T): Int throws Never {{ s.area() + s.double() }}
fn quadruple(s: Shape): Int throws Never {{ s.quadruple() }}
[area(Square{{ 2 }}), double(Square{{ 3 }}), total(Square{{ 1 }}), quadruple(Square{{ 1 }})]"
        ),
        "[4, 18, 3, 4]",
    )]);
    // A `try` around one is reported as needless.
    let shown = warnings(&format!(
        "{SHAPES}let a = try Square{{ 2 }}.quadruple() catch e {{ else => 0 }}\na"
    ));
    assert!(
        shown.contains("this `try` is around code that cannot fail"),
        "{shown}"
    );
    // One that can makes them throw what it throws, and no more.
    let risky = format!(
        "{SHAPES}type Odd = distinct Int\nimpl Shape for Odd {{ fn area(): Int {{ throw Error::InvalidArgument{{ parameter = \"side\"; reason = \"odd\" }} }} }}\n"
    );
    values(&[(
        &format!(
            "{risky}fn area(s: Shape): Int throws Error::InvalidArgument {{ s.area() }}
fn double(s: Square): Int throws Error::InvalidArgument {{ s.double() }}
let caught = try area(Odd{{ 1 }}) catch e {{ Error::InvalidArgument => 0 }}
[area(Square{{ 2 }}), double(Square{{ 3 }}), caught]"
        ),
        "[4, 18, 0]",
    )]);
    for call in ["s.area()", "s.quadruple()"] {
        let shown = failure(&format!(
            "{risky}fn area(s: Shape): Int throws Never {{ {call} }}\narea(Square{{ 2 }})"
        ));
        assert!(
            shown.contains("this definition can also throw `Error::InvalidArgument`"),
            "{shown}"
        );
    }
    // A member that says what it throws keeps it.
    values(&[(
        "type Named = trait { fn name(): String throws Error }
impl Named for Int { fn name(): String { \"int\" } }
fn name(n: Named): String { try n.name() catch e { else => \"failed\" } }
name(1)",
        r#""int""#,
    )]);
}

const PARITY: &str = "type Parity = trait {
    fn even(n: Int): Bool { if n == 0 { true } else { this.odd(n - 1) } }
    fn odd(n: Int): Bool { if n == 0 { false } else { this.even(n - 1) } }
}
type Plain = distinct Int
impl Parity for Plain {}
";

#[test]
fn what_mutual_recursion_through_a_trait_finds_later_still_counts() {
    // Each default is checked while the other is: neither can throw.
    values(&[(
        &format!(
            "{PARITY}fn even(p: Parity): Bool throws Never {{ p.even(4) }}\n[even(Plain{{ 0 }}), Plain{{ 0 }}.odd(3)]"
        ),
        "[true, true]",
    )]);
    // An `impl` that overrides one with a method that can throw makes both
    // throw, through each other, wherever the call is checked from.
    let deep = format!(
        "{PARITY}type Deep = distinct Int\nimpl Parity for Deep {{ fn odd(n: Int): Bool {{ if n > 5 {{ throw \"deep\" }}; n % 2 == 1 }} }}\n"
    );
    for call in ["p.even(4)", "p.odd(3)", "Plain{ 0 }.even(2)"] {
        let shown = failure(&format!(
            "{deep}fn f(p: Parity): Bool throws Never {{ {call} }}\nf(Plain{{ 0 }})"
        ));
        assert!(
            shown.contains("this definition can also throw `Error::Message`"),
            "{call}: {shown}"
        );
    }
    values(&[(
        &format!(
            "{deep}fn f(p: Parity): Bool throws Error::Message {{ p.even(8) }}\nlet r = try f(Deep{{ 0 }}) catch e {{ Error::Message => false }}\n[r, f(Plain{{ 0 }})]"
        ),
        "[false, true]",
    )]);
}

#[test]
fn a_type_parameter_that_stands_for_a_callable_is_given_it_as_a_value() {
    // `g` is not call-only: `apply` calls `f` with one argument. It
    // panicked while the program ran.
    values(&[(
        "fn apply<T>(f: (T): Int, x: T): Int { f(x) }\napply<(): Int>(g => g(), () => 1)",
        "1",
    )]);
}

#[test]
fn generic_definitions_can_call_each_other_before_either_is_checked() {
    values(&[(
        "let fn even<T>(items: List<T>, n: Int): List<T> { if n == 0 { items } else { odd(items, n - 1) } }
let fn odd<T>(items: List<T>, n: Int): List<T> { if n == 0 { [] } else { even(items, n - 1) } }
[even([1], 4), even([1], 3)]",
        "[[1], []]",
    )]);
}

#[test]
fn an_item_of_a_tuple_known_to_be_there_cannot_fail() {
    values(&[(
        "fn a(p: [Int, String]): Int throws Never { p[0] + p[-2] }
fn b(p: [Int, String]?): Int throws Never { if p is None { 0 } else { let [n, _s] = p; n } }
[a([1, \"x\"]), b([2, \"y\"]), b(none)]",
        "[2, 2, 0]",
    )]);
    // An index not known before the program runs, and a pattern of a list
    // whose length is not, can still fail.
    let shown = failure(
        "fn a(p: [Int, String], i: Int): Int | String throws Never { p[i] }\na([1, \"x\"], 0)",
    );
    assert!(
        shown.contains("this definition can also throw `Error::IndexOutOfRange`"),
        "{shown}"
    );
    let shown = failure("fn b(p: List<Int>): Int throws Never { let [n, _m] = p; n }\nb([1, 2])");
    assert!(
        shown.contains("this definition can also throw `Error::PatternLength`"),
        "{shown}"
    );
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

failures! {
    impl_lacking_a_member: "type Shape = trait { fn area(): Float; fn name(): String }\nimpl Shape for Int {\n    fn area(): Float { 1.0 }\n}\n1",
    impl_member_of_the_wrong_type: "type Shape = trait { fn area(): Float }\nimpl Shape for Int { fn area(): String { \"\" } }\n1",
    impl_member_not_in_the_trait: "type Shape = trait { fn area(): Float }\nimpl Shape for Int {\n    fn area(): Float { 1.0 }\n    fn extra(): Int { 1 }\n}\n1",
    impl_of_something_not_a_trait: "impl Int for Bool { }\n1",
    overlapping_impls_of_a_trait: "type T = trait { fn a(): Int }\nimpl T for { x: Int } { fn a(): Int { 1 } }\nimpl T for { y: Int } { fn a(): Int { 2 } }\n1",
    impl_of_a_trait_for_a_type_inside_another: "type T = trait { fn a(): Int }\nimpl T for Int { fn a(): Int { 1 } }\nimpl T for 1 | 2 { fn a(): Int { 2 } }\n1",
    methods_of_one_name_neither_more_specific: "impl { x: Int } { fn a(): Int { 1 } }\nimpl { y: Int } { fn a(): Int { 2 } }\n1",
    impl_inside_a_block: "fn f() {\n    impl Int { fn a(): Int { 1 } }\n    1\n}\nf()",
    enum_bounded_by_a_trait_inside_a_block: "fn f() {\n    type Shape = enum trait { fn area(): Float }\n    1\n}\nf()",
    implementing_debug: "impl Debug for Int { fn debugString(): String { \"\" } }\n1",
    method_that_takes_a_list_of_this_found_while_the_program_runs: "type Join = trait { fn join(others: List<This>): This }\ntype Version = distinct String\nimpl Join for Int { fn join(_others: List<This>): This { this } }\nimpl Join for Version { fn join(_others: List<This>): This { this } }\nfn f<T: Join>(a: T, b: T): T { a.join([b]) }\nf(1, 2)",
    impl_that_conflicts_with_the_preludes: "impl ToString for Int { fn toString(): String { \"x\" } }\n1",
    static_fn_using_this: "impl Int { static fn make(): Int { this } }\nInt.make()",
    static_fn_outside_an_impl: "static fn f() { 1 }\nf()",
    trait_member_without_a_result_type: "type T = trait { fn a() }\n1",
    trait_member_that_is_static: "type T = trait { static fn a(): Int }\n1",
    member_not_implementing_its_enums_trait: "type Shape = enum trait { fn area(): Float }\ntype Shape::Square = { side: Float }\n1",
    implicit_member_of_an_enum_whose_trait_requires_a_method: "type Bad = enum implicit trait { fn need(): Int }\nlet b = Bad::X{ a = 1 }\nb",
    interpolating_a_value_without_to_string: "let o = { a = 1 }\n\"{o}\"",
    interpolating_an_expression_without_to_string: "\"{[1] + [2]}\"",
    method_that_not_every_value_has: "impl Int { fn twice(): Int { this * 2 } }\nlet x: Int | String = 1\nx.twice()",
    method_on_any: "let x: Any = 1\nx.toString()",
    constructing_a_trait: "ToString{ 3 }",
    type_given_in_a_declaration_that_does_not_implement_a_bound: "type Box<T: ToString> = { v: T }\ntype B = Box<{ a: Int }>\ntype C = Box<Int>\nlet c: C = { v = 1 }\nc",
    trait_whose_impls_are_for_itself: "type A = trait { fn a(): Int }\ntype B = trait { fn b(): Int }\nimpl A for B { fn a(): Int { 1 } }\nimpl B for A { fn b(): Int { 2 } }\n1",
    impls_that_differ_only_in_an_output: "type Source<Item> = trait { fn first(): Item }\ntype Box = distinct Int\nimpl Source<Int> for Box { fn first(): Int { 1 } }\nimpl Source<String> for Box { fn first(): String { \"\" } }\n1",
    impls_whose_inputs_overlap: "type Sink<Item> = trait { fn put(item: Item): Int }\ntype Box = distinct Int\nimpl Sink<Int> for Box { fn put(_item: Int): Int { 1 } }\nimpl Sink<Int | Bool> for Box { fn put(_item: Int | Bool): Int { 2 } }\n1",
    impl_type_parameter_nothing_fixes: "type Source<Item> = trait { fn first(): Item }\ntype Box = distinct Int\nimpl<T> Source<T> for Box { fn first(): T { this.first() } }\n1",
    trait_argument_that_does_not_fit: "type Source<Item> = trait { fn first(): Item }\ntype Box = distinct Int\nimpl Source<Int> for Box { fn first(): Int { 1 } }\nfn f(s: Source<String>): String { s.first() }\nf(Box{ 1 })",
    trait_argument_taken_in_does_not_widen: "type Sink<Item> = trait { fn put(item: Item): Int }\ntype Box = distinct Int\nimpl Sink<Int> for Box { fn put(item: Int): Int { item } }\nfn f(s: Sink<Int | String>): Int { s.put(1) }\nf(Box{ 1 })",
    trait_used_without_its_arguments: "type Source<Item> = trait { fn first(): Item }\nfn f(s: Source): Int { 1 }\n1",
    overloaded_method_read_without_a_call: "type Sink<Item> = trait { fn put(item: Item): Int }\ntype Box = distinct Int\nimpl Sink<Int> for Box { fn put(item: Int): Int { item } }\nimpl Sink<String> for Box { fn put(_item: String): Int { 0 } }\nlet f = Box{ 1 }.put\n1",
    overloaded_method_given_what_none_takes: "type Sink<Item> = trait { fn put(item: Item): Int }\ntype Box = distinct Int\nimpl Sink<Int> for Box { fn put(item: Int): Int { item } }\nimpl Sink<String> for Box { fn put(_item: String): Int { 0 } }\nBox{ 1 }.put(true)",
    traits_with_type_parameters_whose_impls_are_for_each_other: "type A<T> = trait { fn a(): T }\ntype B<T> = trait { fn b(): T }\nimpl<T> A<T> for B<T> { fn a(): T { this.b() } }\nimpl<T> B<T> for A<T> { fn b(): T { this.a() } }\nfn f(x: A<Int>): Int { x.a() }\nf(1)",
    impl_for_a_type_that_refers_to_its_trait_with_growing_arguments: "type A<T> = trait { fn a(): T }\nimpl<T> A<T> for { next: A<List<T>>? } { fn a(): T { this.a() } }\nfn f(x: A<Int>): Int { x.a() }\nf({ next = none })",
    trait_member_of_the_wrong_type_given_the_impls_arguments: "type Source<Item> = trait { fn first(): Item }\nimpl Source<Int> for Bool { fn first(): String { \"\" } }\n1",
    two_default_impls_that_overlap: "type Describe = trait { fn describe(): String }\ndefault impl Describe for Any { fn describe(): String { \"a value\" } }\ndefault impl Describe for List<Any> { fn describe(): String { \"a list\" } }\n1",
    two_default_impls_whose_overlap_cannot_be_said: "type Describe = trait { fn describe(): String }\ndefault impl Describe for { a: Int; [String]: Int } { fn describe(): String { \"a\" } }\ndefault impl Describe for { b: Int } { fn describe(): String { \"b\" } }\nimpl Describe for { a: Int; b: Int } { fn describe(): String { \"both\" } }\n1",
    default_impl_without_a_trait: "default impl Int { fn twice(): Int { this * 2 } }\n1",
    implementing_debug_for_an_object_type: "impl Debug for { x: Int } { fn debugString(): String { \"\" } }\n1",
    operator_given_what_its_impl_does_not_take: "type Duration = distinct Int\nimpl Add<Duration, Duration> for Duration { fn add(other: Duration): Duration { Duration{ (this: Int) + other } } }\nDuration{ 1 } + \"x\"",
    operator_on_a_type_parameter_without_a_bound: "fn f<T>(x: T) { x + 1 }\nf(1)",
    equal_by_that_leads_back_to_its_own_type: "type Loop = distinct Int\nimpl Equatable for Loop { fn equalBy(): Any { this } }\nLoop{ 1 } == Loop{ 1 }",
    implementing_equatable_for_an_object_type: "impl Equatable for { x: Int } { fn equalBy(): Any { this.x } }\n1",
    method_that_takes_this_read_without_a_call: "type Ordered = trait { fn compare(other: This): Int }\nimpl Ordered for Int { fn compare(_other: This): Int { 0 } }\nimpl Ordered for String { fn compare(_other: This): Int { 0 } }\nfn f<T: Ordered>(a: T) { a.compare }\nf(1)",
}
