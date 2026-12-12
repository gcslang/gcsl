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
fn duplicate_type_fields_are_local_to_each_run_between_spreads() {
    for count in [0, 15, 16, 17, 40] {
        let pad = (0..count)
            .map(|i| format!("v{i}: Int; "))
            .collect::<String>();
        for (first, next, name) in [
            ("f", "f?", "f"),
            ("f?", "f", "f"),
            ("f", r#"["f"]"#, "f"),
            (r#"["f"]"#, "f", "f"),
            ("[true | 7]", "[7]", "[7]"),
            ("[none]", "[none]", "[None]"),
        ] {
            let source = format!("type R = {{ {first}: Int; {pad}{next}: String }}; 1");
            let error = failure(&source);
            assert!(
                error.contains(&format!("lists the field `{name}` twice")),
                "{source}: {error}"
            );
        }
        let source = format!("type R = {{ f: Int; {pad}...{{ p: String }}; f: String }}; 1");
        assert_eq!(value(&source), "1");
    }
}

#[test]
fn wide_views_keep_runtime_order_and_hide_unlisted_names_and_other_keys() {
    for count in [31, 32, 64] {
        let fields = (0..count)
            .map(|i| format!("f{i} = {i}"))
            .collect::<Vec<_>>()
            .join("; ");
        let schema = (0..count)
            .rev()
            .map(|i| format!("f{i}: Int"))
            .collect::<Vec<_>>()
            .join("; ");
        let source = format!(
            r#"let v: Any = {{ hidden = true; {fields}; [77] = "secret" }}
match v {{
    {{ {schema} }} => [v.len(), v.keys()[0], v.get("f1"), v.has("hid" + "den"), v.has(70 + 7)]
    else => []
}}"#
        );
        assert_eq!(
            value(&source),
            format!(r#"[{count}, "f0", 1, false, false]"#)
        );
    }
}

#[test]
fn wide_objects_keep_field_positions_through_spreads_and_computed_keys() {
    let fields = (0..48)
        .map(|i| format!("x{i} = {i}"))
        .collect::<Vec<_>>()
        .join("; ");
    let base = format!("let base = {{ {fields} }}\n");
    assert_eq!(
        value(&format!(
            r#"{base}let r = {{ ...base; x39 = 77; [0] = 4; ["x35"] = 900; last = 11 }}
[r.x0, r.x39, r[0], r.x35, r.last]"#
        )),
        "[0, 77, 4, 900, 11]"
    );
    assert_eq!(
        value(&format!(
            r#"{base}let m: {{ [String]: Int }} = {{ x35 = 900 }}
let r = {{ ...base; ...m; x39 = 77; last = 11 }}
[r.x0, r.x39, r.x35, r.last]"#
        )),
        "[0, 77, 900, 11]"
    );
    assert!(
        failure(&format!("{{ {fields}; x38 = 88 }}")).contains("the field `x38` is declared twice")
    );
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

/// `o.has(k)` and `o.get(k)` find a key through the object's index, as
/// `k in o` does, and a call of a method of a large object costs no pass
/// over its fields: at `f2c6067`, filling the call's result walked every
/// field (`held_depth`), which `d9be251` stopped, so 32,000 calls on
/// 32,000 fields took 1.9 s optimized, against 0.3 s for `in`. This took
/// 5.5 s optimized there, against 0.54 s since, and about 5 s without
/// optimizations.
#[test]
fn has_and_get_are_not_quadratic_at_40_000_fields() {
    let text = "let o = (for i in 0..40000 { i }).keyed(i => \"k{i}\")
(for i in 0..40000 { o.has(\"k{i}\") and o.get(\"k{i}\") == i }).filter(found => found).len()";
    assert_eq!(value(text), "40000");
}

/// `o.pick(k)` finds the key through the object's index, and costs no pass
/// over the object's fields: at `da23d65` it went through every field at
/// each call, so 2,000 calls on 32,000 fields took about two minutes
/// optimized.
#[test]
fn pick_is_not_quadratic_at_20_000_fields() {
    let text = "let o = (for i in 0..20000 { i }).keyed(i => \"k{i}\")
(for i in 0..20000 { o.pick(\"k{i}\", \"zz\")[\"k{i}\"] == i }).filter(found => found).len()";
    assert_eq!(value(text), "20000");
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

#[test]
fn every_use_of_a_generic_distinct_type_must_hold_comparable_keys() {
    let program = |key: &str| {
        format!(
            "type Box<T> = distinct {{ value: T }}
fn get(x: {key}, map: Object) {{ map[x] }}
1"
        )
    };
    for key in [
        "[Box<Int>, Box<Range>]",
        "[Box<Range>, Box<Int>]",
        "Box<Box<Range>>",
    ] {
        assert!(
            failure(&program(key)).contains("a key is a value that can be compared, not a range")
        );
    }
    assert!(failure(&program("[Box<Int>, Box<(): Int>]")).contains("not a function"));
    assert_eq!(value(&program("[Box<Int>, Box<String>]")), "1");
}

#[test]
fn checking_a_recursive_key_follows_changed_arguments_until_the_type_repeats() {
    let table = |second: &str| {
        format!(
            "type Pair<A, B> = distinct {{ value: A; child: Pair<B, A>? }}
type Table = {{ [Pair<Int, {second}>]: Int }}
1"
        )
    };
    assert_eq!(value(&table("String")), "1");
    assert!(
        failure(&table("Range")).contains("a key is a value that can be compared, not a range")
    );

    // A written key can be resolved before the declarations are checked
    // for arguments that would grow without end.
    let growing = "type A<T> = distinct { next: B<T>? }
type B<T> = distinct { next: A<List<T>>?; value: T }
type Table = { [A<Range>]: Int }
1";
    let errors = failure(growing);
    assert!(errors.contains("a type that refers to itself must use the same arguments"));
    assert!(errors.contains("a key is a value that can be compared, not a range"));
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
fn a_parameter_keeps_the_callers_choice_of_record_projection() {
    values(&[
        (
            r#"type B = { tag: "b"; n: Float; flag?: Bool }
type A = { tag: String; n: Int; flag?: Bool }
fn f(x: B | A) { x.n }
let x: B | A = { tag = "a"; n = 1 }
[x.n, f({ tag = "a"; n = 1 }), f(x), f({ tag = "a"; n = 2; flag = true }), f({ tag = "b"; n = 3 })]"#,
            "[1, 1, 1, 2, 3.0]",
        ),
        (
            r#"type B = { tag: "b"; n: Float; [String]: Bool }
type A = { tag: "a"; n: Int; [String]: Bool }
fn f(x: B | A) { x.n }
fn pass(x: A) { f(x) }
[pass({ tag = "a"; n = 1; extra = false }), f({ tag = "b"; n = 2; extra = true })]"#,
            "[1, 2.0]",
        ),
        (
            r#"type B = { tag: "b"; n: Float; flag?: Bool }
type A = { tag: "a"; n: Int; flag?: Bool }
fn f(x: List<B | A>) { x[0].n }
fn read(x: { item: B | A }) { x.item.n }
[f([{ tag = "a"; n = 1 }]), read({item = { tag = "a"; n = 2 }})]"#,
            "[1, 2]",
        ),
        (
            r#"type B = { tag: "b"; n: Float; flag?: Bool }
type A = { tag: "a"; n: Int; flag?: Bool }
fn f(x: B | A) { x.n }
fn caller(g: ({ tag: "b"; n: Int }): Int | Float) { g({ tag = "b"; n = 4 }) }
caller(f)"#,
            "4.0",
        ),
        (
            r#"type B = { tag: "b"; n: Float; flag?: Bool }
type A = { tag: "a"; n: Int; flag?: Bool }
fn f(x: B | A) { x.n }
fn tag(): "a" { abort "unused tag" }
f({ tag = tag(); n = 7; flag = abort "unused flag" })"#,
            "7",
        ),
    ]);
}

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

/// `pick` gives the fields with the keys it was given in the object's own
/// order, whatever order they were given in, and skips a key the object
/// does not have and a key given twice: on objects of 16 fields or fewer,
/// searched field by field, and larger ones, which keep an index, with
/// fewer keys than fields and as many or more.
#[test]
fn pick_keeps_the_object_s_order_and_skips_what_it_does_not_have() {
    values(&[
        (
            "let o = { a = 1; b = 2; [80] = 3 }
let [zz, x, upper, text] = [\"zz\" + \"\", \"x\" + \"\", \"A\" + \"\", \"80\" + \"\"]
[o.pick(80, \"a\"), o.pick(zz, \"b\", \"b\"), o.pick(), o.pick(80, \"b\", \"a\", x), o.pick(upper, text)]",
            "[{ a = 1; [80] = 3 }, { b = 2 }, {}, { a = 1; b = 2; [80] = 3 }, {}]",
        ),
        (
            "let o = { ...for i in 0..40 { { [\"k{i}\"] = i } } }
let every = for i in 0..50 { \"k{49 - i}\" }
[o.pick(\"k30\", \"k2\", \"zz\", \"k17\"), o.pick(...every).keys() == o.keys()]",
            "[{ k2 = 2; k17 = 17; k30 = 30 }, true]",
        ),
        // Sixteen fields are searched one by one, seventeen through an
        // index.
        (
            "let o16 = { ...for i in 0..16 { { [i] = i } } }
let o17 = { ...for i in 0..17 { { [i] = i } } }
[o16.pick(15, 3, 99), o17.pick(16, 3, 99), o16.pick(...for i in 0..20 { 19 - i }) == o16]",
            "[{ [3] = 3; [15] = 15 }, { [3] = 3; [16] = 16 }, true]",
        ),
    ]);
}

/// `pick` finds a key by `==`, through `Equatable`, as `in` does, and keeps
/// the object's own key: on a small object and on one with an index.
#[test]
fn pick_follows_equatable() {
    values(&[
        (
            &format!(
                "{NAME}let o = {{ [Name{{ \"Zlib\" }}] = 1; b = 2; [Name{{ \"Curl\" }}] = 3 }}
let p = o.pick(Name{{ \"curl\" }}, Name{{ \"ZLIB\" }}, \"zlib\")
[p.len(), p[Name{{ \"zlib\" }}], p[Name{{ \"CURL\" }}], p]"
            ),
            "[2, 1, 3, { [Name{ \"Zlib\" }] = 1; [Name{ \"Curl\" }] = 3 }]",
        ),
        (
            &format!(
                "{NAME}let o = {{ ...for i in 0..30 {{ {{ [Name{{ \"N{{i}}\" }}] = i }} }} }}
let p = o.pick(Name{{ \"n29\" }}, Name{{ \"n4\" }}, \"N4\")
[p.len(), p]"
            ),
            "[2, { [Name{ \"N4\" }] = 4; [Name{ \"N29\" }] = 29 }]",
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

/// The diagnostics of `text`, which must run, rendered: its warnings.
fn warnings(text: &str) -> String {
    let mut sources = SourceMap::new();
    let outcome = run(&mut sources, "input", text);
    let rendered = render(&outcome.diagnostics, &sources, Color::Never);
    assert!(outcome.value.is_some(), "`{text}` should run:\n{rendered}");
    rendered
}

/// The type of `expr`, after `setup`, as a diagnostic shows it.
fn type_of(setup: &str, expr: &str) -> String {
    let text = format!("{setup}\nlet shown: Bool = {expr}\nshown");
    let rendered = failure(&text);
    let start = rendered
        .find("its value is ")
        .unwrap_or_else(|| panic!("no type in:\n{rendered}"));
    let line = &rendered[start + "its value is ".len()..];
    line[..line.find('\n').unwrap_or(line.len())].to_owned()
}

/// Asking an object about its fields.
#[test]
fn asking_an_object() {
    values(&[
        (
            "let o = { a = 1; b = \"x\" }
[o.len(), o.isEmpty(), {}.isEmpty(), o.keys(), o.values(), o.entries()]",
            "[2, false, true, [\"a\", \"b\"], [1, \"x\"], [[\"a\", 1], [\"b\", \"x\"]]]",
        ),
        (
            "let o = { a = 1; [80] = \"http\" }
let k: String = \"a\"
[o.has(k), o.has(80), o.has(\"zz\" + \"\"), o.get(k), o.get(\"q\" + \"\")]",
            "[true, true, false, 1, none]",
        ),
        // In the order the fields were made, which is the value's.
        (
            "let x: { a: Int; b: Int } = { b = 1; a = 2 }\nx.keys()",
            "[\"b\", \"a\"]",
        ),
        // Values are not computed by asking for them.
        (
            "let o = { a = 1; b = throw \"never\" }\n[o.len(), o.keys(), o.values().len()]",
            "[2, [\"a\", \"b\"], 2]",
        ),
        // A method a field hides, through its type.
        (
            "let row = { keys = 3; b = 1 }\n[row.keys, Object.keys(row)]",
            "[3, [\"keys\", \"b\"]]",
        ),
    ]);
}

/// The types of what asking an object gives.
#[test]
fn asking_an_object_types() {
    let setup = "let o: { a: Int; b: String } = { a = 1; b = \"x\" }
let m: { best: Int; [String]: Int } = { best = 1 }";
    assert_eq!(type_of(setup, "o.keys()"), "a list, `List<\"a\" | \"b\">`");
    assert_eq!(type_of(setup, "o.values()"), "a list, `List<Int | String>`");
    assert_eq!(
        type_of(setup, "o.entries()"),
        "a list, `List<[\"a\", Int] | [\"b\", String]>`"
    );
    assert_eq!(type_of(setup, "m.keys()"), "a list, `List<String>`");
    assert_eq!(type_of(setup, "o.get(\"a\")"), "`Int | None`");
    assert_eq!(
        type_of(setup, "Object.keys(o)"),
        "a list, `List<\"a\" | \"b\">`"
    );
}

/// The methods see the fields the type lists, as a loop does, except the
/// spreads `merge` and `mergeDeep`.
#[test]
fn the_methods_see_the_fields_the_type_lists() {
    values(&[
        (
            "fn get(): Any { { a = 1; b = \"s\" } }
let x = get()
match x { { a: Int } => [x.keys(), x.len(), x.has(\"b\" + \"\"), x.merge({}) == { a = 1; b = \"s\" }]; else => [] }",
            "[[\"a\"], 1, false, true]",
        ),
        (
            "fn tidy<T: { name: String; debug: Bool }>(x: T) { x.omit(\"debug\") }
let given = { name = \"a\"; debug = true; extra = 1 }
tidy(given)",
            "{ name = \"a\" }",
        ),
    ]);
}

/// Making a new object from one's fields.
#[test]
fn making_an_object() {
    values(&[
        (
            "let o = { a = 1; b = 2; c = 3 }
[o.pick(\"a\", \"c\"), o.omit(\"b\"), o.filter((_k, v) => v > 1), o.mapValues(v => v * 10)]",
            "[{ a = 1; c = 3 }, { a = 1; c = 3 }, { b = 2; c = 3 }, { a = 10; b = 20; c = 30 }]",
        ),
        (
            "let o = { a = 1; b = 2 }\no.mapKeys(k => k + \"!\")",
            "{ `a!` = 1; `b!` = 2 }",
        ),
        (
            "let o = { a = 1; b = 2 }\ntry o.mapKeys(_k => \"same\") catch err { Error::DuplicateKey => err.key }",
            "\"same\"",
        ),
        // A spread: `other`'s fields replace, in their place.
        (
            "{ a = 1; b = 2 }.merge({ b = 3; c = 4 })",
            "{ a = 1; b = 3; c = 4 }",
        ),
        (
            "let base = { build = { jobs = 1; cc = \"gcc\" }; name = \"x\" }
base.mergeDeep({ build = { jobs = 4 } })",
            "{ build = { jobs = 4; cc = \"gcc\" }; name = \"x\" }",
        ),
        // `mapValues` computes a field only when it is needed.
        (
            "let o = { a = 1; b = 0 }\nlet m = o.mapValues(v => 10 // v)\n[m.a, m.len()]",
            "[10, 2]",
        ),
        // `each` runs its body for each field, in order.
        (
            "let mut seen = []\n{ a = 1; b = 2 }.each((k, _v) => { seen := seen + [k] })\nseen",
            "[\"a\", \"b\"]",
        ),
    ]);
}

/// A function in an object stays bound to the object it was taken from,
/// as a conversion keeps it, except in a spread, which binds it to the new
/// object.
#[test]
fn functions_in_objects() {
    values(&[(
        "let shape = { width = 2; fn area(): Int { this.width * 3 } }
let areas = for f in shape.values() { if f is (): Int { f() } else { 0 } }
[shape.omit(\"width\").area(), shape.pick(\"area\").area(), shape.merge({ width = 5 }).area(), areas]",
        "[6, 6, 15, [0, 6]]",
    )]);
}

/// Only a spread rebinds a function (the language design, section 4): a
/// function is bound to the block it is declared in, and put as a value in
/// another object it still reads that block's fields. The first case
/// panicked, binding `boots` to `o`, which has no `size`.
#[test]
fn a_function_put_in_another_object_reads_its_own_block() {
    values(&[
        (
            "let b = { size = 1; fn boots(): Int { size }; o = { g = boots }; r = o.g() }\nb.r",
            "1",
        ),
        // Through a list, and through a `let`, as well.
        (
            "let b = { size = 1; fn boots(): Int { size }; xs = [boots]; let f = boots; o = { g = xs[0]; h = f } }
[b.o.g(), b.o.h(), { size = 5; g = b.xs[0] }.g()]",
            "[1, 1, 1]",
        ),
        // In an object with a field of the same name, it still reads its own.
        (
            "let b = { size = 1; fn boots(): Int { size }; o = { size = 5; g = boots } }\nb.o.g()",
            "1",
        ),
        // Through a field of its block that names it.
        (
            "let b = { size = 1; fn boots(): Int { size }; g = boots; o = { size = 5; h = g } }\nb.o.h()",
            "1",
        ),
        // Even when the field could hold something else. An alias in the
        // same block still follows the receiver of a spread.
        (
            "let b = {
    size = 1
    fn boots(): Int { size }
    g: ((): Int) | None = boots
    alias = g
    nested = { size = 9; h = g }
    plain = { h = g }
}
let copy = { ...b; size = 5 }
[if b.nested.h is (): Int { b.nested.h() } else { 0 },
 if b.plain.h is (): Int { b.plain.h() } else { 0 },
 if copy.alias is (): Int { copy.alias() } else { 0 }]",
            "[1, 1, 5]",
        ),
    ]);
}

/// A spread copies an object, and the copy's functions read the copy's
/// fields: one declared in the block, and one a field of the block names,
/// as `g = boots`, alike.
#[test]
fn a_spread_rebinds_the_functions_of_the_block() {
    values(&[
        (
            "let b = { size = 1; fn boots(): Int { size }; g = boots; h = (boots); i = g }
let o = { ...b; size = 5 }
[o.boots(), o.g(), o.h(), o.i(), b.boots(), b.g()]",
            "[5, 5, 5, 5, 1, 1]",
        ),
        // Called inside the block's functions, on the copy.
        (
            "let b = { size = 1; fn boots(): Int { size }; fn twice(): Int { boots() * 2 } }
{ ...b; size = 5 }.twice()",
            "10",
        ),
        // A function put in an object, then spread with it, is not that
        // object's: it keeps its own block.
        (
            "let b = { size = 1; fn boots(): Int { size }; o = { g = boots } }
{ ...b.o; size = 5 }.g()",
            "1",
        ),
    ]);
}

/// A method read without being called stays bound to its object, put in
/// another object or spread with one; and a lambda reads what it captured,
/// whatever object holds it.
#[test]
fn a_method_read_uncalled_and_a_lambda_are_not_rebound() {
    values(&[
        (
            "let shape = { width = 2; fn area(): Int { width * 3 } }
let o = { width = 9; f = shape.area }
[o.f(), { ...o; width = 7 }.f()]",
            "[6, 6]",
        ),
        // A function its block's own function gives is bound to the object
        // that one was called on.
        (
            "let b = { size = 1; fn boots(): Int { size }; fn get(): () -> Int { boots } }
[{ ...b; size = 5 }.get()(), b.get()()]",
            "[5, 1]",
        ),
        (
            "let b = { size = 1; g = () => size; fn boots(): Int { size }; h = () => boots() }
let o = { ...b; size = 5 }
[o.g(), o.h(), { size = 9; g = b.g; h = b.h }.g()]",
            "[1, 1, 1]",
        ),
    ]);
}

/// A dynamic read keeps the spread's receiver. Reading the same function
/// again after computing it must give the same result.
#[test]
fn looking_up_a_function_binds_it_to_the_object() {
    values(&[(
        r#"let base = { size = 1; fn boots(): Int { size } }
let p = { ...base; size = 3 }
let key: String = "boots"
let o = { size = 9; h = p[key]; f = p.get(key); g = p.get("boots") }
[if o.h is (): Int { o.h() } else { 0 },
 if o.f is (): Int { o.f() } else { 0 },
 if o.g is (): Int { o.g() } else { 0 }]"#,
        "[3, 3, 3]",
    )]);
}

/// A loop over an object gives a function in it bound to it, as a read
/// does: put in an object without the field it reads, it still reads its
/// own object's. It was given unbound, and that call panicked.
#[test]
fn a_loop_over_an_object_gives_its_functions_bound() {
    values(&[(
        "let shape = { width = 2; fn area(): Int { this.width * 3 } }
let copied = { area = (for k, v in shape if k == \"area\" { v })[0] }
if copied.area is (): Int { copied.area() } else { 0 }",
        "6",
    )]);
}

/// A lambda that changes its caller's bindings is refused by a method
/// that keeps it, named as it was called.
#[test]
fn a_lambda_that_changes_bindings_given_to_map_values() {
    insta::assert_snapshot!(failure(
        "let mut n = 0
let m = { a = 1 }.mapValues(v => { n := n + 1; v })
[m, n]"
    ));
}

/// The types of the objects the methods make.
#[test]
fn making_an_object_types() {
    let setup = "let o: { a: Int; b: String; [String]: Bool } = { a = 1; b = \"x\" }
let name: String = \"a\"";
    assert_eq!(type_of(setup, "o.pick(\"a\")"), "an object, `{ a: Int }`");
    assert_eq!(
        type_of(setup, "o.omit(\"a\")"),
        "an object, `{ b: String; [String]: Bool }`"
    );
    assert_eq!(
        type_of(setup, "o.pick(name)"),
        "an object, `{ a?: Int; b?: String; [String]: Bool }`"
    );
    assert_eq!(
        type_of(setup, "o.filter((_k, _v) => true)"),
        "an object, `{ a?: Int; b?: String; [String]: Bool }`"
    );
    assert_eq!(
        type_of(setup, "o.mapValues(v => [v])"),
        "an object, `{ a: [Int | String | Bool]; b: [Int | String | Bool]; [String]: [Int | String | Bool] }`"
    );
    assert_eq!(
        type_of("let o = { a = 1 }", "o.merge({ b = \"x\" })"),
        "an object, `{ a: 1; b: \"x\" }`"
    );
}

#[test]
fn deep_merges_check_a_shared_pair_once_including_a_bad_replacement() {
    use std::fmt::Write;
    let mut defs = String::new();
    for (name, leaf) in [("A", "1"), ("B", "Int")] {
        writeln!(defs, "type {name}0 = {{ jobs: {leaf} }}").unwrap();
        for i in 1..=24 {
            writeln!(
                defs,
                "type {name}{i} = {{ left: {name}{prev}; right: {name}{prev} }}",
                prev = i - 1
            )
            .unwrap();
        }
    }
    defs.push_str("fn merge(a: A24, b: B24) { a.mergeDeep(b) }\nlet _m = merge\n1");
    assert_eq!(value(&defs), "1");
    let invalid = failure(&defs.replace("jobs: Int", "jobs: String"));
    assert_eq!(invalid.matches("error:").count(), 1, "{invalid}");
    assert!(invalid.contains("replaces `jobs`"), "{invalid}");
}

#[test]
fn merge_checks_each_alias_application_once_on_both_sides() {
    use std::fmt::Write;
    let mut defs = String::from("type A0<T> = { jobs: T }\n");
    for i in 1..=9 {
        writeln!(defs, "type A{i}<T> = A{prev}<T> | A{prev}<T>", prev = i - 1).unwrap();
    }
    let source = format!(
        "{defs}
fn f(x: A9<Int>) {{ [x.merge(x), x.mergeDeep(x), {{ config = x }}.mergeDeep({{ config = x }})] }}
f({{ jobs = 1 }})"
    );
    assert_eq!(
        value(&source),
        "[{ jobs = 1 }, { jobs = 1 }, { config = { jobs = 1 } }]"
    );

    for types in ["A0<Int> | A0<Int>", "A0<String> | A0<Int> | A0<Int>"] {
        let bad = format!(
            r#"{defs}
fn f(x: {types}) {{ {{ config = x }}.mergeDeep({{ config = {{ jobs = "bad" }} }}) }}
let _unused = f
1"#
        );
        let error = failure(&bad);
        assert_eq!(error.matches("error:").count(), 1, "{error}");
        assert!(
            error.contains("could replace `jobs` in `config`"),
            "{error}"
        );
    }
}

#[test]
fn deep_replacements_fit_each_object_they_can_change() {
    // The result as a whole fits the second arm. Replacing the first
    // arm's integer is still a type error.
    let source = r#"fn settings(local: Bool) {
    let build = if local { { jobs = 2 } } else { { name = "ci" } }
    { config = { build = build } }.mergeDeep({ config = { build = { jobs = false; name = "ci" } } })
}
settings(true)"#;
    let error = failure(source);
    assert!(error.contains("could replace `jobs`"), "{error}");
    assert!(
        error.contains("`build`") && error.contains("`config`"),
        "{error}"
    );
    assert_eq!(error.matches("error:").count(), 1, "{error}");
    assert_eq!(
        value(&source.replace("false", "3")),
        r#"{ config = { build = { jobs = 3; name = "ci" } } }"#
    );

    let direct = failure(r#"{ a = { [1] = 2 } }.mergeDeep({ a = { [1] = "no" } })"#);
    assert!(direct.contains("replaces `[1]`"), "{direct}");
    assert_eq!(direct.matches("error:").count(), 1, "{direct}");
}

/// `merge` is typed as a spread, with its checks.
#[test]
fn merge_is_a_spread() {
    insta::assert_snapshot!(failure(
        "let _a = { mode = \"debug\" }.merge({ mode = 3 })
let m: { [String]: String } = { x = \"y\" }
let _b = { n = 1 }.merge(m)"
    ));
}

/// A key a field of the type can never have is warned about.
#[test]
fn a_key_the_type_never_has() {
    insta::assert_snapshot!(warnings(
        "let o = { a = 1 }\n[o.get(\"zz\"), o.has(\"zz\"), o.pick(\"zz\")]"
    ));
}

/// The methods of every iterable that make an object.
#[test]
fn iterables_that_make_objects() {
    values(&[
        (
            "let pkgs = [{ name = \"a\"; kind = \"lib\" }, { name = \"b\"; kind = \"bin\" }, { name = \"c\"; kind = \"lib\" }]
pkgs.group(p => p.kind)",
            "{ lib = [{ name = \"a\"; kind = \"lib\" }, { name = \"c\"; kind = \"lib\" }]; bin = [{ name = \"b\"; kind = \"bin\" }] }",
        ),
        (
            "[\"x\", \"yy\"].keyed(s => s.len())",
            "{ [1] = \"x\"; [2] = \"yy\" }",
        ),
        (
            "[[\"a\", 1], [\"b\", 2]].toObject()",
            "{ a = 1; b = 2 }",
        ),
        (
            "{ a = 1; b = 2 }.entries().toObject()",
            "{ a = 1; b = 2 }",
        ),
        (
            "try [1, 2].keyed(n => n % 1) catch err { Error::DuplicateKey => err.key }",
            "\"[0]\"",
        ),
        (
            "(1..4).group(n => n % 2)",
            "{ [1] = [1, 3]; [0] = [2] }",
        ),
    ]);
    assert_eq!(
        type_of(
            "fn kinds(pkgs: List<{ kind: \"lib\" | \"bin\" }>) { pkgs.group(p => p.kind) }",
            "kinds([])"
        ),
        "an object, `{ lib?: List<{ kind: \"lib\" | \"bin\" }>; bin?: List<{ kind: \"lib\" | \"bin\" }> }`"
    );
}
