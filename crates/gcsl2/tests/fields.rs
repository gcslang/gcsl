//! A field wins over a method of the same name, and any method is
//! reached through its type: running programs to a value or
//! diagnostics.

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

/// The value of `text`, as it is shown, and its rendered diagnostics,
/// which must be warnings.
fn warned(text: &str) -> (String, String) {
    let mut sources = SourceMap::new();
    let outcome = run(&mut sources, "input", text);
    let rendered = render(&outcome.diagnostics, &sources, Color::Never);
    match outcome.value {
        Some(value) => (value.to_string(), rendered),
        None => panic!("`{text}` should run:\n{rendered}"),
    }
}

/// A method every object has, for the programs below.
const SIZE: &str = "impl { [Any]: Any } { fn size(): Int { 9 } }\n";

#[test]
fn a_field_the_type_names_wins() {
    values(&[
        // A method of every object does not take a field away, and is
        // reached through its type.
        (
            &format!(
                "{SIZE}let o = {{ size = 1 }}\n[o.size, Object.size(o), {{ other = 2 }}.size()]"
            ),
            "[1, 9, 9]",
        ),
        // A key type made only of literals makes named fields.
        (
            &format!(
                "{SIZE}type F = {{ [\"size\" | \"other\"]: Int }}\nlet f: F = {{ size = 1; other = 2 }}\nf.size"
            ),
            "1",
        ),
        // A field that holds a function is called as one.
        (
            "impl { [Any]: Any } { fn run(): Int { 0 } }
let job = { run = () => 3 }
job.run()",
            "3",
        ),
        // With `?.`, read and called.
        (
            &format!(
                "{SIZE}let a: {{ size: Int }}? = {{ size = 1 }}\nlet b: {{ size: (): Int }}? = none\n[a?.size, b?.size()]"
            ),
            "[1, none]",
        ),
    ]);
}

#[test]
fn a_method_a_field_always_hides_is_warned_of() {
    // A type's own method does not take its field away, and is reached
    // through the type.
    let (value, rendered) = warned(
        "type Row = { keys: Int }
impl Row { fn keys(): Int { 0 } }
let r: Row = { keys = 7 }
[r.keys, Row.keys(r)]",
    );
    assert_eq!(value, "[7, 0]");
    insta::assert_snapshot!(rendered);
    // A distinct type names what its payload names.
    let (value, rendered) = warned(
        "type Pkg = distinct { name: String }
impl Pkg { fn name(): String { \"m\" } }
let p = Pkg{ name = \"f\" }
[p.name, Pkg.name(p)]",
    );
    assert_eq!(value, "[\"f\", \"m\"]");
    assert!(
        rendered.starts_with("warning: every value of `Pkg` has a field `name`"),
        "{rendered}"
    );
}

#[test]
fn a_users_method_does_not_take_the_preludes_fields_away() {
    // `Error::EqualityLoop` is `{ name: String }`, so an `impl` for every
    // such object applies to it: its `message()` still reads its field.
    values(&[(
        "type C = trait { fn name(): String }
type P = { name: String }
impl C for P { fn name(): String { \"m\" } }
fn g(c: C) { c.name() }
let p: P = { name = \"f\" }
[p.name, g(p)]",
        "[\"f\", \"m\"]",
    )]);
}

#[test]
fn a_type_parameter_names_what_its_bound_names() {
    values(&[
        (
            &format!(
                "{SIZE}fn f<T: {{ size: Int }}>(x: T) {{ x.size }}
fn g<T: {{ [Any]: Any }}>(x: T) {{ x.size() }}
fn h(x: Any) {{ x.debugString() }}
[f({{ size = 1 }}), g({{ size = 1 }}), h(3)]"
            ),
            "[1, 9, \"3\"]",
        ),
        // So does an object that spreads one.
        (
            &format!(
                "{SIZE}fn f<T: {{ size: Int }}>(x: T): Int {{ let y = {{ ...x; b = 1 }}; y.size }}\nf({{ size = 1 }})"
            ),
            "1",
        ),
    ]);
}

#[test]
fn an_entry_of_a_type_for_other_fields_is_not_named() {
    values(&[(
        &format!(
            "{SIZE}let m: {{ [String]: Int }} = {{ size = 1; other = 2 }}\n[m.size(), m[\"size\"], m.other]"
        ),
        "[9, 1, 2]",
    )]);
}

#[test]
fn a_traits_own_members_win_on_a_value_of_the_trait() {
    values(&[
        (
            "type Named = trait { fn name(): String { \"m\" } }
impl Named for { name: String } {}
fn g(n: Named) { n.name() }
g({ name = \"f\" })",
            "\"m\"",
        ),
        // Inside an `impl` for an object type, `This` names its fields.
        (
            "type Named = trait { fn name(): String }
type P = { name: String }
impl Named for P { fn name(): String { \"m\" } }
impl P { fn shout(): String { \"{this.name}!\" } }
fn g(n: Named) { n.name() }
let p: P = { name = \"f\" }
[p.name, g(p), Named.name(p), P.name(p), p.shout()]",
            "[\"f\", \"m\", \"m\", \"m\", \"f!\"]",
        ),
    ]);
}

#[test]
fn an_error_member_with_a_field_named_as_a_method() {
    // Made without a declaration: warned of where it is made.
    let (value, rendered) = warned(
        "fn load(): Int { throw Error::Config{ message = \"bad port\" } }
try load() catch err { Error::Config => [err.message, Error.message(err)] }",
    );
    assert_eq!(
        value,
        "[\"bad port\", \"Error::Config{{ message = \\\"bad port\\\" }}\"]"
    );
    insta::assert_snapshot!(rendered);
    // Declared: warned of where it is declared.
    let (_, rendered) = warned(
        "type Error::Bad = { message: String }
impl Error for Error::Bad {}
1",
    );
    assert!(
        rendered.starts_with(
            "warning: the field `message` of `Error::Bad` hides `Error`'s method `message` after a dot"
        ),
        "{rendered}"
    );
}

#[test]
fn a_hidden_error_method_is_reported_once_per_member_across_definitions() {
    let (_, rendered) = warned(
        r#"fn a() { Error::Config{ message = "a" } }
fn b() { Error::Config{ message = "b" } }
[a(), b(), Error::Config{ message = "c" }, Error::Other{ message = "d" }]"#,
    );
    let warnings: Vec<_> = rendered
        .lines()
        .filter(|line| line.starts_with("warning:"))
        .collect();
    assert_eq!(warnings.len(), 2, "{rendered}");
    assert!(warnings[0].contains("Error::Config"), "{rendered}");
    assert!(warnings[1].contains("Error::Other"), "{rendered}");
}

#[test]
fn static_members_and_methods_share_one_set_of_names() {
    insta::assert_snapshot!(failure(
        "type D = trait { fn twice(): Int { 2 } }
type V = distinct Int
impl D for V {}
impl V { static fn twice(): Int { 5 } }
V.twice()"
    ));
    insta::assert_snapshot!(failure(
        "impl Int | Float { fn half(): Float { this / 2 } }
impl Int { static fn half(): Int { 7 } }
[Int.half(), 4.half()]"
    ));
}

#[test]
fn a_method_through_its_type() {
    values(&[
        // Built-in types, converting the value as a parameter does.
        (
            "type Version = distinct String
impl Version { fn major(): Int { 1 } }
let v = Version{ \"1.2\" }
[String.len(v), Int.abs(-3), Float.abs(3), Version.major(v), Int.max(1, 2)]",
            "[3, 3, 3.0, 1, 2]",
        ),
        // Not called, a function that takes the value first.
        (
            "type Version = distinct String
impl Version { fn major(): Int { 1 } }
fn apply(f: (Version): Int, x: Version): Int { f(x) }
let split = String.split
[apply(Version.major, Version{ \"1.2\" }), split(\"a b\", none, none)]",
            "[1, [\"a\", \"b\"]]",
        ),
        // An alias of a union finds its `impl`.
        ("type Num = Int | Float\nNum.sign(-2)", "-1"),
        // A generic type finds its arguments from the value, or is given
        // them.
        (
            "type Box<T> = distinct { v: T }
impl<T> Box<T> { fn get(): T { this.v } }
[List.len([1, 2]), List<Int>.len([1, 2]), Box.get(Box<Int>{ v = 3 })]",
            "[2, 2, 3]",
        ),
        // An overload set is chosen by the arguments after the value.
        (
            "type Duration = distinct Int
impl Multiply<Int, Duration> for Duration { fn multiply(other: Int): Duration { Duration{ (this: Int) * other } } }
impl Multiply<Duration, Duration> for Duration { fn multiply(other: Duration): Duration { Duration{ (this: Int) * (other: Int) } } }
let d = Duration{ 2 }
[(Duration.multiply(d, 3): Int), (Duration.multiply(d, d): Int)]",
            "[6, 4]",
        ),
    ]);
}

#[test]
fn a_method_value_forwards_rest_arguments_order_and_callback_state() {
    values(&[
        ("let abs: (Int): Float = Float.abs\nabs(-2) + 1.0", "3.0"),
        (
            "impl Float { fn plus(x: Float): Float { this + x } }\nlet add: (Int, Int): Float = Float.plus\nadd(2, 3)",
            "5.0",
        ),
        (
            "impl Int { fn plus(...xs: Int): Int { this + xs.len() } }\nlet plus = Int.plus\n[plus(2), plus(2, 1, 4)]",
            "[2, 4]",
        ),
        (
            "impl Int { fn next() -> Int { this + 1 } }\nlet step = Int.next\nstep(3)",
            "4",
        ),
        (
            r#"impl Int { fn apply(f: (Int): Int): Int { f(this) } }
let apply = Int.apply
let mut n = 3
let result = apply(2, x => { n += x; n })
[result, n]"#,
            "[5, 5]",
        ),
        (
            r#"impl Int { fn apply(f: (Int): Int, g: (Int): Int, ...items: Int): Int { g(f(this)) + items.len() } }
let apply = Int.apply
let mut a = 2
let mut b = 3
let result = apply(4, x => { a += x; a }, y => { b += y; b }, 7, 8)
[result, a, b]"#,
            "[11, 6, 9]",
        ),
        (
            r#"impl Int { fn apply(f: (Int): Int): Int { f(this) } }
let apply = Int.apply
try apply(1, _x => throw "bad") catch 7"#,
            "7",
        ),
    ]);
}

#[test]
fn a_method_through_a_trait_uses_the_values_own_impl() {
    values(&[
        (
            "[Comparable.compare(1, 2), ToString.toString(3)]",
            "[-1, \"3\"]",
        ),
        (
            "type V = distinct Int
impl Comparable for V { fn compare(_other: This): Int { 7 } }
[Comparable.compare(V{ 1 }, V{ 2 }), Int.compare(V{ 1 }, V{ 2 })]",
            "[7, -1]",
        ),
    ]);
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
    field_of_some_values_and_method_of_others: "impl { [Any]: Any } { fn size(): Int { 9 } }\nlet a = if true { { size = 1 } } else { { other = 2 } }\na.size",
    field_called_as_the_method_it_hides: "impl { [Any]: Any } { fn keys(): List<String> { [] } }\nlet config = { keys = 3 }\nconfig.keys()",
    field_of_a_named_type_called_as_the_method_it_hides: "type Row = { keys: Int }\nimpl Row { fn keys(): Int { 0 } }\nlet r: Row = { keys = 7 }\nr.keys()",
    method_through_a_type_without_the_value: "Int.debugString()",
    method_through_a_type_given_a_value_of_another_type: "type Version = distinct String\nimpl Version { fn major(): Int { 1 } }\nVersion.major(1)",
    method_through_a_type_given_the_value_by_name: "String.len(text = \"a\")",
    type_without_the_member: "type Version = distinct String\nimpl Version { fn major(): Int { 1 } }\nVersion.majr(Version{ \"1\" })",
    method_through_a_trait_given_values_of_two_types: "Comparable.compare(1, \"a\")",
    method_through_a_trait_that_takes_this_not_called: "let f = Comparable.compare\n1",
    overloaded_method_through_a_type_not_called: "type Duration = distinct Int\nimpl Multiply<Int, Duration> for Duration { fn multiply(other: Int): Duration { Duration{ (this: Int) * other } } }\nimpl Multiply<Duration, Duration> for Duration { fn multiply(other: Duration): Duration { Duration{ (this: Int) * (other: Int) } } }\nlet f = Duration.multiply\n1",
    method_through_a_union_whose_methods_differ: "type Num = Int | Float\nNum.abs(2.5)",
    interpolating_a_type: "\"{Int}\"",
}
