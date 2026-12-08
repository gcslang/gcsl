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

/// An object of more fields than are searched one by one finds each key
/// through an index, as it is made and once made.
#[test]
fn large_objects() {
    values(&[
        (
            "let o = { ...for i in 0..100 { { [\"k{i}\"] = i } } }
[o[\"k57\"], \"k99\" in o, \"k100\" in o, o[\"k0\"]]",
            "[57, true, false, 0]",
        ),
        // A replacement keeps the first one's place.
        (
            "let o = { ...for i in 0..40 { { [i % 20] = i } } }
[o[3], for k, _v in o { k }]",
            "[23, [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19]]",
        ),
        // Equal whatever the order of their fields.
        (
            "let a = { ...for i in 0..50 { { [i] = i * 2 } } }
let b = { ...for i in 0..50 { { [49 - i] = (49 - i) * 2 } } }
[a == b, a == { ...b; [7] = 0 }]",
            "[true, false]",
        ),
        // Keys of other kinds, through the index.
        (
            "let o = { ...for i in 0..30 { { [[i, \"x\"]] = i; [{ n = i }] = -i } } }
[o[[12, \"x\"]], o[{ n = 12 }]]",
            "[12, -12]",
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

/// A type parameter can be a key type, and its values keys: each call
/// checks that it is given a type of keys. It was refused at `b8c5aba`.
#[test]
fn a_type_parameter_as_a_key_type() {
    values(&[
        (
            "fn ks<K, V>(o: { [K]: V }): List<K> { for k, _v in o { k } }
ks({ a = 1; b = \"s\" })",
            "[\"a\", \"b\"]",
        ),
        (
            "fn copy<K, V>(o: { [K]: V }): { [K]: V } { { ...for k, v in o { { [k] = v } } } }
copy({ [80] = \"http\"; [443] = \"https\" })",
            "{ [80] = \"http\"; [443] = \"https\" }",
        ),
        // What is found for `K` is the keys' type.
        (
            "fn ks<K, V>(o: { [K]: V }): List<K> { for k, _v in o { k } }
let found: List<\"a\" | \"b\"> = ks({ a = 1; b = 2 })
found",
            "[\"a\", \"b\"]",
        ),
    ]);
}

/// A type parameter taken as a key type is given only a type of keys.
#[test]
fn a_type_parameter_as_a_key_type_given_a_callable() {
    insta::assert_snapshot!(failure(
        "fn ks<K, V>(o: { [K]: V }): List<K> { for k, _v in o { k } }
ks<(Int): Int, Int>({})"
    ));
}

/// An `equalBy()` that gives a range cannot be compared: at `b8c5aba` a
/// value was not equal to itself.
#[test]
fn an_equal_by_that_gives_a_range() {
    values(&[(
        "type V = distinct String
impl Equatable for V { fn equalBy(): Any { 1..3 } }
try V{ \"a\" } == V{ \"a\" } catch err { Error::InvalidArgument => err.parameter; else => \"other\" }",
        "\"equalBy\"",
    )]);
    insta::assert_snapshot!(failure(
        "type V = distinct String
impl Equatable for V { fn equalBy(): Any { 1..3 } }
V{ \"a\" } == V{ \"a\" }"
    ));
}

/// A field can be optional: an object fits whether or not it has it, and
/// reading it gives an optional value.
#[test]
fn optional_fields() {
    values(&[
        (
            "type Server = { name: String; port?: Int }
let a: Server = { name = \"a\" }
let b: Server = { name = \"b\"; port = 80 }
[a.port, b.port, (b.port ?? 0) + 1, a, b]",
            "[none, 80, 81, { name = \"a\" }, { name = \"b\"; port = 80 }]",
        ),
        // A key that is not a name.
        (
            "type Ports = { [80]?: String; [443]?: String }
let p: Ports = { [443] = \"https\" }
p",
            "{ [443] = \"https\" }",
        ),
        // Given a type, an object keeps the optional field it has.
        (
            "fn f(s: { port?: Int }) { s }
let given = { port = 1; other = 2 }
f(given)",
            "{ port = 1 }",
        ),
    ]);
}

/// An optional field is shown as it is written, and a value of another
/// type does not fit it.
#[test]
fn optional_fields_shown_and_checked() {
    insta::assert_snapshot!(failure(
        "type Server = { name: String; port?: Int }
let s: { name: String; port?: Int } = { name = \"s\" }
let wrong: Server = { name = \"w\"; port = \"x\" }
let shown: Bool = s
let u = if true { { a = 1 } } else { { b = \"b\" } }
let spread: Bool = { ...u; c = 1 }
let twice: { a: Int; a?: Int } = { a = 1 }"
    ));
}

/// A type whose names are compared without case, for the programs below.
const NAME: &str = "type Name = distinct String
impl Equatable for Name { fn equalBy(): Any { this.lower() } }
";

/// Two keys are the same when `==` says they are, through `Equatable`, at
/// any depth in the key.
#[test]
fn keys_follow_equatable() {
    values(&[
        (
            &format!(
                "{NAME}let o = {{ [Name{{ \"Zlib\" }}] = 1 }}
[Name{{ \"zlib\" }} in o, o[Name{{ \"ZLIB\" }}], Name{{ \"curl\" }} in o]"
            ),
            "[true, 1, false]",
        ),
        // Inside a list or an object that is the key.
        (
            &format!(
                "{NAME}let o = {{ [[Name{{ \"A\" }}, 1]] = \"x\"; [{{ n = Name{{ \"B\" }} }}] = \"y\" }}
[o[[Name{{ \"a\" }}, 1]], o[{{ n = Name{{ \"b\" }} }}]]"
            ),
            "[\"x\", \"y\"]",
        ),
        // A replacing key wins, in the replaced field's place.
        (
            &format!(
                "{NAME}let o = {{ [Name{{ \"A\" }}] = 1; b = 2 }}
let k = for key, _v in ({{ ...o; ...{{ [Name{{ \"a\" }}] = 3 }} }}) {{ key }}
k[0] == Name{{ \"a\" }}"
            ),
            "true",
        ),
        // A key of another type is another key.
        (
            &format!("{NAME}let o = {{ [Name{{ \"a\" }}] = 1 }}\n\"a\" in o"),
            "false",
        ),
    ]);
}

/// Two keys made equal by `equalBy()` in one block are one key twice.
#[test]
fn keys_made_equal_by_equatable_twice() {
    insta::assert_snapshot!(failure(&format!(
        "{NAME}{{ [Name{{ \"A\" }}] = 1; [Name{{ \"a\" }}] = 2 }}"
    )));
}

/// A key whose `equalBy()` leads back to its own type, or gives what
/// cannot be a key, fails.
#[test]
fn keys_whose_equal_by_cannot_be_a_key() {
    insta::assert_snapshot!(failure(
        "type Loop = distinct String
impl Equatable for Loop { fn equalBy(): Any { [this] } }
{ [Loop{ \"a\" }] = 1 }"
    ));
    values(&[(
        "type R = distinct String
impl Equatable for R { fn equalBy(): Any { 1..3 } }
try { [R{ \"a\" }] = 1 } catch err { Error::InvalidArgument => err.parameter; else => \"other\" }",
        "\"key\"",
    )]);
}

/// `obj[key]` with a key known only while running throws for a key that is
/// not there, and gives the field's type; `get` gives `none`.
#[test]
fn a_key_not_found() {
    values(&[
        (
            "let ports: { [String]: Int } = { http = 80 }
let name: String = \"ftp\"
try ports[name] catch err { Error::KeyNotFound => err.key }",
            "\"ftp\"",
        ),
        (
            "let ports: { [String]: Int } = { http = 80 }
let name: String = \"http\"
ports[name] + 1",
            "81",
        ),
        (
            "let ports: { [Int]: String } = { [80] = \"http\" }
let port: Int = 21
try ports[port] catch err { Error::KeyNotFound => err.key }",
            "\"[21]\"",
        ),
    ]);
    insta::assert_snapshot!(failure(
        "let ports: { [String]: Int } = { http = 80 }
let name: String = \"ftp\"
ports[name]"
    ));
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
