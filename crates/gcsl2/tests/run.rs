//! Running programs from source text to a value or diagnostics.

use std::path::Path;
use std::sync::Arc;

use gcsl2::diagnostics::{Color, render};
use gcsl2::{MAX_CHECK_DEPTH, MAX_NESTING, MemoryHost, Options, SourceMap, run, run_file};

#[test]
fn a_branch_merges_the_last_version_and_restores_the_entry_for_its_sibling() {
    let text = "fn pair(b: Bool, c: Bool) {
        let mut x = 1
        let mut y = 2
        if b {
            x += 3
            y += x
            if c { x += 10 }
            x += y
        } else { y += x }
        [x, y]
    }
    [pair(true, true), pair(true, false), pair(false, true)]";
    assert_eq!(value(text), "[[20, 6], [10, 6], [1, 3]]");
}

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

#[test]
fn a_private_name_and_the_field_it_hides_have_separate_values_in_a_method() {
    assert_eq!(
        value(
            "let o = { x = 1; let x = 2; fn pair() { [this.x, x] } }
[o.pair(), { ...o; x = 3 }.pair()]"
        ),
        "[[1, 2], [3, 2]]"
    );
    // A bare name that resolved to the field at first use cannot
    // silently become a private binding before the declaration.
    let source = "let o = { x = 1; y = f(); let x = 2; fn f() { x }; z = x }\no.y";
    let outcome = run(&mut SourceMap::new(), "input", source);
    assert!(outcome.diagnostics.iter().any(|problem| {
        problem
            .message
            .contains("`x` is declared again between them")
    }));
}

#[test]
fn quick_fixes_only_insert_mut_on_declarations_that_allow_it() {
    for text in [
        "fn change(x: Int): Int { x := 1; x }",
        "fn f(): Int { 1 }\nf := () => 2",
        "let [a] = [1]\na := 2\na",
        "type Size = Int\nSize := 2",
        "tools.x = 1\ntools := { x = 2 }",
    ] {
        let mut sources = SourceMap::new();
        let outcome = run(&mut sources, "input", text);
        let error = outcome
            .diagnostics
            .iter()
            .find(|d| d.message.contains("cannot be changed"))
            .unwrap_or_else(|| panic!("{text}: {:?}", outcome.diagnostics));
        assert!(
            error.suggestions.is_empty(),
            "{text}: {:?}",
            error.suggestions
        );
    }
}

#[test]
fn quick_fixes_do_not_rename_fields_read_by_an_object_pattern() {
    for text in [
        "let { count } = { count = 1 }\n1",
        "let [{ `field id` }] = [{ `field id` = 1 }]\n1",
        "fn f({ count }: { count: Int }): Int { 2 }",
    ] {
        let mut sources = SourceMap::new();
        let outcome = run(&mut sources, "input", text);
        let warning = outcome
            .diagnostics
            .iter()
            .find(|d| d.message.contains("is never used"))
            .unwrap_or_else(|| panic!("{text}: {:?}", outcome.diagnostics));
        assert!(
            warning.suggestions.is_empty(),
            "{text}: {:?}",
            warning.suggestions
        );
    }
}

#[test]
fn default_fixes_leave_comments_in_standalone_and_chained_defaults() {
    for (text, warnings, edits) in [
        ("1 ?? # keep 😀\r\n 2", 1, 0),
        ("1 ?? ( # keep\n 2)", 1, 0),
        ("1 ?? 2 ?? # keep\n 3", 2, 0),
        ("1 ?? # keep\n 2 ?? 3", 2, 1),
        ("1 ?? \"# string\"", 1, 1),
        ("1 ?? 2 # outside", 1, 1),
    ] {
        let mut sources = SourceMap::new();
        let outcome = run(&mut sources, "input", text);
        assert_eq!(outcome.diagnostics.len(), warnings, "{text}");
        let suggestions: Vec<_> = outcome
            .diagnostics
            .iter()
            .flat_map(|diagnostic| &diagnostic.suggestions)
            .collect();
        assert_eq!(suggestions.len(), edits, "{text}");
        for suggestion in suggestions {
            assert_eq!(suggestion.message, "remove the default");
            let range = suggestion.edits[0].span.range;
            assert!(!text[range].contains("# keep"));
        }
    }
}

#[test]
fn applying_a_quick_fix_keeps_the_rest_of_the_source_and_checks() {
    for (text, expected) in [
        (r#""😀\{{42}""#, r#""😀\\{{{42}""#),
        (r#""{42}\}😀""#, r#""{42}\\}}😀""#),
        (
            "let `if` = 2\nlet x = 5\nx-if",
            "let `if` = 2\nlet x = 5\nx - `if`",
        ),
        (
            "let `true` = 2\nlet `3d` = 5\ntrue-3d+1",
            "let `true` = 2\nlet `3d` = 5\n`true` - `3d` + 1",
        ),
        (
            "let `+foo` = 2\nlet x = 5\nx-+foo",
            "let `+foo` = 2\nlet x = 5\nx - `+foo`",
        ),
        (
            "defkind test<R>(_name: String, body: () -> R) -> R { body() }\ntest boots() { 1 }\ntest-boots()",
            "defkind test<R>(_name: String, body: () -> R) -> R { body() }\ntest boots() { 1 }\ntest@boots()",
        ),
        (
            "defkind `run test`<R>(_name: String, body: () -> R) -> R { body() }\n`run test` `wide name`() { 1 }\n`run test`@`wide names`()",
            "defkind `run test`<R>(_name: String, body: () -> R) -> R { body() }\n`run test` `wide name`() { 1 }\n`run test`@`wide name`()",
        ),
        (
            "defkind test<R>(_name: String, body: () -> R) -> R { body() }\nlet x = { test `if`() { 1 } }\nx # keep 😀\r\n .test@iff()",
            "defkind test<R>(_name: String, body: () -> R) -> R { body() }\nlet x = { test `if`() { 1 } }\nx # keep 😀\r\n .test@`if`()",
        ),
        (
            "defkind test<R>(_name: String, body: () -> R) -> R { body() }\nlet x = { test hello() { 1 } }\nx?.test@helloo()",
            "defkind test<R>(_name: String, body: () -> R) -> R { body() }\nlet x = { test hello() { 1 } }\nx?.test@hello()",
        ),
        (
            "let `a b` = 1\n`a b` += 2\n`a b`",
            "let mut `a b` = 1\n`a b` += 2\n`a b`",
        ),
        ("x = 1\nx += 1", "mut x = 1\nx += 1"),
        ("let [count] = [1]\n2", "let [_count] = [1]\n2"),
        (
            "total = 10\r\n  - # subtract 🧩\r\n    2",
            "total = 10 -\r\n  # subtract 🧩\r\n    2",
        ),
        (
            "static # keep 😀\r\nfn f(): Int { 1 }\nf()",
            "# keep 😀\r\nfn f(): Int { 1 }\nf()",
        ),
        (
            "type Q = (escaping # keep 😀\r\n Int) -> Int\n1",
            "type Q = (# keep 😀\r\n Int) -> Int\n1",
        ),
        (
            "type Q = ((escaping # keep 😀\r\n Int)) -> Int\n1",
            "type Q = ((# keep 😀\r\n Int)) -> Int\n1",
        ),
        (
            "defkind test<R>(_name: String, body: () : R): R { body() }\ntest boots() -> # keep 😀\r\n { 1 }\ntest@boots()",
            "defkind test<R>(_name: String, body: () : R): R { body() }\ntest boots() # keep 😀\r\n { 1 }\ntest@boots()",
        ),
        (
            "defkind test<R>(_name: String, body: () : R): R { body() }\ntest boots() # keep 😀\r\n -> Int { 1 }\ntest@boots()",
            "defkind test<R>(_name: String, body: () : R): R { body() }\ntest boots() # keep 😀\r\n : Int { 1 }\ntest@boots()",
        ),
        (
            "fn tools.run(): Int { 1 }\nx = fn@tools.run()",
            "fn tools.run(): Int { 1 }\nx = tools.run()",
        ),
        (
            "fn `tools.run`(): Int { 1 }\nx = fn@`tools.run`()",
            "fn `tools.run`(): Int { 1 }\nx = `tools.run`()",
        ),
    ] {
        let mut sources = SourceMap::new();
        let outcome = run(&mut sources, "input", text);
        let edits: Vec<_> = outcome
            .diagnostics
            .iter()
            .flat_map(|d| &d.suggestions)
            .flat_map(|s| &s.edits)
            .collect();
        let [edit] = edits.as_slice() else {
            panic!("{text}: {edits:?}")
        };
        let mut fixed = text.to_owned();
        fixed.replace_range(
            std::ops::Range::<usize>::from(edit.span.range),
            &edit.replacement,
        );
        assert_eq!(fixed, expected);
        value(&fixed);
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

/// The rendered warnings for `text`, which must run, followed by its value.
fn warned(text: &str) -> String {
    let mut sources = SourceMap::new();
    let outcome = run(&mut sources, "input", text);
    let rendered = render(&outcome.diagnostics, &sources, Color::Never);
    match outcome.value {
        Some(value) if !outcome.diagnostics.is_empty() => format!("{rendered}value: {value}"),
        _ => panic!("`{text}` should run with warnings:\n{rendered}"),
    }
}

/// Checks each expression's value. Expected values are Python's, except
/// where a comment says otherwise.
fn values(cases: &[(&str, &str)]) {
    for (text, expected) in cases {
        assert_eq!(value(text), *expected, "`{text}`");
    }
}

#[test]
fn deep_forward_calls_link_on_a_small_stack() {
    // The first definition needs the last one before any of their
    // statements have run. A recursive replay overflows the test thread.
    let mut source = String::new();
    for i in 0..1500 {
        source.push_str(&format!("fn f{i}(): Int {{ f{}() }}\n", i + 1));
    }
    source.push_str("fn f1500(): Int { 7 }\n[f0(), f749()]");
    assert_eq!(value(&source), "[7, 7]");
}

#[test]
fn a_first_default_can_be_given_by_position_or_left_out() {
    values(&[
        (
            "fn f(x: Int = 2, y: Int = 3): Int { x * 10 + y }\n[f(), f(1), f(y = 4), f(x = 1), f(...[1])]",
            "[23, 13, 24, 13, 13]",
        ),
        (
            "fn f(x: Int = 2, y: Int): Int { x * 10 + y }\n[f(1, 3), f(y = 4)]",
            "[13, 24]",
        ),
        ("let f = (x: Int = 2) => x + 1\n[f(), f(5)]", "[3, 6]"),
        (
            "fn f(x: Int = 2): Int { x }\nfn apply(g: (Int): Int): Int { g(7) }\napply(f)",
            "7",
        ),
    ]);
}

#[test]
fn a_first_default_given_by_position_cannot_also_be_named() {
    insta::assert_snapshot!(failure("fn f(x: Int = 2): Int { x }\nf(1, x = 3)"));
}

#[test]
fn a_callable_type_test_distinguishes_first_and_later_defaults() {
    assert_eq!(
        value(
            r#"
fn first(x: Int = 2): Int { x }
fn later(x: Int, y: Int = 3): Int { x + y }
fn first_fits(f: Any): Bool { f is (Never): Any }
fn later_fits(f: Any): Bool { f is (Never, Never): Any }
[first_fits(first), later_fits(later)]
"#
        ),
        "[true, false]"
    );
}

#[test]
fn an_unknown_method_suggests_a_visible_method_of_similar_spelling() {
    insta::assert_snapshot!(failure(r#""abc".startsWth("a")"#));
    let diagnostic = failure(r#""x".toInt()"#);
    assert!(
        diagnostic.contains("`String` has no method `toInt`"),
        "{diagnostic}"
    );
}

#[test]
fn static_values_are_lazy_and_read_through_the_type() {
    values(&[(
        r#"
type Scale = distinct Int
let base = 20
impl Scale {
    static offset = base + 1
    static unused = abort "unneeded static value"
    static fn next(): Int { Scale.offset + 1 }
}
fn from_prelude(): Float { Float.pi }
let ty = Scale
[ty.offset, Scale.next(), from_prelude(), Float.e]
"#,
        "[21, 22, 3.141592653589793, 2.718281828459045]",
    )]);
}

#[test]
fn a_static_value_and_a_method_share_one_name() {
    insta::assert_snapshot!(failure(
        "type Sample = distinct Int\nimpl Sample { static code = 7 }\nimpl Sample { fn code(): Int { 7 } }\n1"
    ));
}

#[test]
fn static_values_in_generic_impls_do_not_need_type_arguments() {
    assert_eq!(
        value(
            r#"
let base = 6
impl<T> List<T> {
    static size = base + 1
    static fn one(item: T): List<T> { [item] }
}
[(type List<Int>).size, (type List<String>).size, (type List<Int>).one(2)]
"#,
        ),
        "[7, 7, [2]]"
    );
}

#[test]
fn a_static_value_cannot_use_an_impl_type_parameter() {
    insta::assert_snapshot!(failure(
        "impl<T> List<T> { static itemType = type T }\n(type List<Int>).itemType"
    ));
    for initializer in ["T", "(1: T)", "type This"] {
        let diagnostic = failure(&format!(
            "impl<T> List<T> {{ static bad = {initializer} }}\n(type List<Int>).bad"
        ));
        assert!(
            diagnostic.contains("a static value belongs to the type, not to one use of it"),
            "{diagnostic}"
        );
    }
}

#[test]
fn a_static_declaration_recovers_at_the_next_member() {
    let diagnostic =
        failure("impl Int {\n    static bad =\n    static fn good(): Int { 2 }\n}\nInt.good()");
    assert!(
        diagnostic.contains("expected an expression"),
        "{diagnostic}"
    );
    assert!(!diagnostic.contains("has no method `good`"), "{diagnostic}");
    assert_eq!(
        value("let static = 2\nimpl Int {\n    static n =\n        static\n}\nInt.n"),
        "2"
    );
}

/// The program's streams and value, as separate parts of the result.
fn printed(text: &str) -> String {
    let mut sources = SourceMap::new();
    let outcome = run(&mut sources, "input", text);
    assert!(
        outcome.diagnostics.is_empty(),
        "{}",
        render(&outcome.diagnostics, &sources, Color::Never)
    );
    format!(
        "stdout:\n{}\nstderr:\n{}\nvalue: {}",
        outcome.stdout,
        outcome.stderr,
        outcome.value.unwrap()
    )
}

#[test]
fn printing_uses_to_string_and_can_choose_the_stream_and_end() {
    insta::assert_snapshot!(printed(r#"import "io"
type Report = { code: Int }
impl ToString for Report { fn toString(): String { "code {this.code}" } }
print("raw text")
print(42, end = "!")
print({ count = 2 }, to = io.stderr)
eprint("done", end = ".")
print(Report{ code = 7 })
7"#), @r"
    stdout:
    raw text
    42!code 7

    stderr:
    { count = 2 }
    done.
    value: 7
    ");
}

#[test]
fn printing_accepts_a_writer_implemented_in_the_program() {
    insta::assert_snapshot!(printed(r#"import Writer from "io"
type Prefix = { text: String }
impl Writer for Prefix {
    fn write(text: String) -> {} { eprint(this.text + text, end = "") }
}
print("content", to = Prefix{ text = "note: " })"#), @r"
    stdout:

    stderr:
    note: content

    value: {}
    ");
}

#[test]
fn printing_fits_a_function_with_a_narrow_throws_clause() {
    let mut sources = SourceMap::new();
    let outcome = run(
        &mut sources,
        "input",
        r#"fn announce(problem: Bool) -> Int throws Error::Message {
    print("building")
    if problem { throw "could not build" }
    7
}
announce(false)"#,
    );
    assert!(
        outcome.diagnostics.is_empty(),
        "{}",
        render(&outcome.diagnostics, &sources, Color::Never)
    );
    assert_eq!(outcome.stdout, "building\n");
    assert!(outcome.succeeded());
}

const LAZY_LIBRARY_FAILURE: &str =
    "fn parse(s: String): Int { Int.parse(s) }\nprint(parse(\"zz\"))";

#[test]
fn a_lazy_library_failure_points_at_the_call_that_failed() {
    insta::assert_snapshot!(failure(LAZY_LIBRARY_FAILURE));
}

#[test]
fn an_inline_library_argument_failure_points_at_the_inner_call() {
    insta::assert_snapshot!(failure(r#"print(Int.parse("zz"))"#));
}

#[test]
fn an_author_call_needing_a_value_uses_the_same_trace_wording() {
    insta::assert_snapshot!(failure(
        r#"fn need(n: Int) -> Int { n + 1 }
fn parse(s: String): Int { Int.parse(s) }
need(parse("zz"))"#
    ));
}

#[test]
fn a_library_abort_forwarding_an_author_error_points_at_the_throw() {
    insta::assert_snapshot!(failure(
        r#"type Report = { code: Int }
impl ToString for Report {
    fn toString(): String {
        let fail = (code: Int) => throw "bad code {code}"
        fail(this.code)
    }
}
print(Report{ code = 7 })"#
    ));
}

#[test]
fn a_full_library_trace_keeps_its_original_failure_and_steps() {
    let mut sources = SourceMap::new();
    let path = Path::new("/input.gcsls");
    let host = MemoryHost::new().with_file(path, LAZY_LIBRARY_FAILURE);
    let outcome = run_file(
        &mut sources,
        Arc::new(host),
        &Options::new().with_library_trace(),
        path,
    )
    .unwrap();
    assert!(!outcome.succeeded());
    insta::assert_snapshot!(render(&outcome.diagnostics, &sources, Color::Never));
}

/// A failure inside a list a library method made lazily is reported at the
/// author's call of the method, the nearest the author wrote, not at the
/// call that needed the list, though the method's call had returned
/// before the list was read (the language design, section 13).
#[test]
fn a_failure_in_a_lazy_library_list_points_at_the_call_that_made_it() {
    insta::assert_snapshot!(failure(r#"print([1, "a"].sort())"#));
}

/// The same, a list made by `sort` in each lazy item of a `map`.
#[test]
fn a_failure_in_a_lazy_library_list_made_inside_map_points_at_that_call() {
    insta::assert_snapshot!(failure(r#"print([[2, 1], [1, "a"]].map(p => p.sort()))"#));
}

/// The same, in the test of a `filter`.
#[test]
fn a_failure_in_a_lazy_library_list_made_inside_filter_points_at_that_call() {
    insta::assert_snapshot!(failure(
        r#"print([[2, 1], [1, "a"]].filter(p => p.sort().len() > 0))"#
    ));
}

/// The same, in a chain of lazy library calls, each reading the one
/// before.
#[test]
fn a_failure_in_a_chain_of_lazy_library_calls_points_at_the_call_that_failed() {
    insta::assert_snapshot!(failure(
        r#"print([1, "a"].map(x => x).filter(_x => true).sort().take(1))"#
    ));
}

/// The full trace of such a failure shows the library's steps, then the
/// author's call that made the list, then what needed it.
#[test]
fn a_full_library_trace_of_a_lazy_library_list_shows_the_call_that_made_it() {
    let mut sources = SourceMap::new();
    let path = Path::new("/input.gcsls");
    let host = MemoryHost::new().with_file(path, r#"print([1, "a"].sort())"#);
    let outcome = run_file(
        &mut sources,
        Arc::new(host),
        &Options::new().with_library_trace(),
        path,
    )
    .unwrap();
    assert!(!outcome.succeeded());
    // Where each step is, in order, without the library's lines, which
    // change as the library does.
    let rendered = render(&outcome.diagnostics, &sources, Color::Never);
    let places: Vec<&str> = rendered
        .lines()
        .filter_map(|line| line.split_once("╭▸ ").map(|(_, place)| place))
        .map(|place| place.split(':').next().unwrap_or(place))
        .collect();
    let at = |line: &str| rendered.lines().any(|shown| shown.ends_with(line));
    assert_eq!(
        places,
        [
            "<prelude/iterable.gcsl>",
            "<prelude/iterable.gcsl>",
            "/input.gcsls",
            "<prelude/print.gcsl>",
            "<prelude/print.gcsl>",
            "/input.gcsls",
        ],
        "{rendered}"
    );
    assert!(
        at("╭▸ /input.gcsls:1:7") && at("╭▸ /input.gcsls:1:1"),
        "{rendered}"
    );
}

#[test]
fn debug_writes_once_from_unordered_code_and_passes_its_value_through() {
    insta::assert_snapshot!(printed(r#"fn traced(n: Int): Int { debug(n, label = "n") }
let value = traced(7)
[value, value, traced(7)]"#), @r"
    stdout:

    stderr:
    n: 7

    value: [7, 7, 7]
    ");
}

#[test]
fn integer_arithmetic() {
    values(&[
        ("1 + 2 * 3", "7"),
        ("(1 + 2) * 3", "9"),
        ("10 - 2 - 3", "5"),
        ("7 // 2", "3"),
        ("-7 // 2", "-4"),
        ("7 // -2", "-4"),
        ("-7 % 2", "1"),
        ("7 % -2", "-1"),
        ("2 ** 10", "1024"),
        ("0 ** 0", "1"),
        ("2 ** 100", "1267650600228229401496703205376"),
        ("-2 ** 2", "-4"),
        ("(-2) ** 2", "4"),
        ("2 ** 3 ** 2", "512"),
        ("- - 3", "3"),
        ("0xff + 0o17 + 0b101", "275"),
        ("1_000_000", "1000000"),
        ("9223372036854775807 + 1", "9223372036854775808"),
    ]);
}

#[test]
fn true_division_gives_a_float() {
    values(&[
        ("6 / 3", "2.0"),
        ("1 / 3", "0.3333333333333333"),
        ("(2 ** 53 + 1) / 1", "9007199254740992.0"),
        ("1 / 2 ** 1074", "5e-324"),
        ("-1 / 2", "-0.5"),
    ]);
}

#[test]
fn float_arithmetic() {
    values(&[
        ("0.1 + 0.2", "0.30000000000000004"),
        ("1 + 2.5", "3.5"),
        ("2.5 * 2", "5.0"),
        ("-7.0 // 2.0", "-4.0"),
        ("-7.0 % 2.0", "1.0"),
        ("7.0 % -2.0", "-1.0"),
        ("-0.5 // 1.0", "-1.0"),
        ("0.5 % -1.0", "-0.5"),
        ("7 // 2.0", "3.0"),
        ("2.0 ** -1", "0.5"),
        ("2 ** 0.5", "1.4142135623730951"),
        ("1e16", "1e16"),
        ("1.5e-3", "0.0015"),
        ("1e-400", "0.0"),
        ("-0.0", "-0.0"),
    ]);
}

#[test]
fn arithmetic_on_an_int_or_a_float() {
    // A value of type `Int | Float` is converted to a float, as an integer
    // mixed with a float is.
    values(&[
        ("let x: Int | Float = 1\nx + 1", "2.0"),
        ("let x: Int | Float = 2.5\nx + 1", "3.5"),
        ("(if true { 1 } else { 2.5 }) + 1", "2.0"),
        ("let x: Int | Float = 7\nx // 2", "3.0"),
        ("let x: Int | Float = 3\n2 ** x", "8.0"),
        ("let x: 1 | 2 | Float = 3.0\nx / 2", "1.5"),
        ("let mut x = if true { 1 } else { 2.5 }\nx += 1\nx", "2.0"),
    ]);
}

#[test]
fn comparing_and_negating_an_int_or_a_float() {
    // Compared exactly, whichever each is; negated, it stays what it is.
    values(&[
        (
            "let x: Int | Float = 1\n[x < 2, x == 1.0, x > 0.5]",
            "[true, true, true]",
        ),
        (
            "let x: Int | Float = 2.5\nlet y: Int | Float = 2\n[x > y, y <= x, 0 < y < x]",
            "[true, true, true]",
        ),
        (
            "let x: Int | Float = 9007199254740993\nx == 9007199254740992.0",
            "false",
        ),
        ("let x: Int | Float = 1\n-x", "-1"),
        ("let x: Int | Float = 2.5\n-x", "-2.5"),
    ]);
}

#[test]
fn logical_operators() {
    values(&[
        ("true and false", "false"),
        ("true or false", "true"),
        ("not true", "false"),
        ("not not true", "true"),
        // `and` binds tighter than `or`, and `not` tighter than both.
        ("true or false and false", "true"),
        ("not true or true", "true"),
        ("not false and false", "false"),
        // `not` binds looser than comparisons.
        ("not 1 == 2", "true"),
        ("1 < 2 and 2 < 3", "true"),
    ]);
}

#[test]
fn logical_operators_stop_early() {
    // The second operand would fail if it were evaluated.
    values(&[
        ("false and 1 // 0 == 0", "false"),
        ("true or 1 // 0 == 0", "true"),
    ]);
    assert!(failure("true and 1 // 0 == 0").starts_with("error: division by zero"));
}

#[test]
fn comparison_chains() {
    values(&[
        ("1 < 2 < 3", "true"),
        ("0 <= 5 < 10", "true"),
        ("0 <= 10 < 10", "false"),
        ("3 > 2 >= 2 > 1", "true"),
        ("1 < 2.5 < 3", "true"),
        // A chain stops at the first false comparison, so the operand after
        // it is never evaluated.
        ("3 < 2 < 1 // 0", "false"),
        ("(1 < 2) == true", "true"),
    ]);
    assert!(failure("1 < 2 < 1 // 0").starts_with("error: division by zero"));
}

#[test]
fn comparisons() {
    values(&[
        ("1 < 2", "true"),
        ("2 <= 1", "false"),
        ("1 == 1.0", "true"),
        ("1 != 1.5", "true"),
        ("2 ** 53 + 1 > 9007199254740992.0", "true"),
        ("2 ** 1024 > 1e308", "true"),
        ("0.0 == -0.0", "true"),
        ("true == true", "true"),
        ("true != false", "true"),
        ("(1 < 2) == true", "true"),
        ("1 + 1 == 2", "true"),
    ]);
}

#[test]
fn appending_text_over_a_range_keeps_the_original_reads() {
    programs(&[
        (
            r#"let mut s = "🚃"
for i in (-9..=9).step(4) { s += "é{i}-{i}" }
s"#,
            r#""🚃é-9--9é-5--5é-1--1é3-3é7-7""#,
        ),
        (
            r#"let mut s = ""
for i in (-9223372036854775808..=9223372036854775807).step(9223372036854775807) {
    s += "x{i}"
}
s"#,
            r#""x-9223372036854775808x-1x9223372036854775806""#,
        ),
        (
            r#"let mut s = 1
for i in 0..4 { s := "{s}-{i}" }
s"#,
            r#""1-0-1-2-3""#,
        ),
        (
            r#"let mut s = "z"
for i in 0..3 { s := "{s}{s}{i}" }
s"#,
            r#""zz0zz01zz0zz012""#,
        ),
        (
            r#"let mut s = ""
for i in 0..10 { if i >= 3 { break }; s += "x{i}" }
s"#,
            r#""x0x1x2""#,
        ),
        (
            r#"let mut s: String = throw "unused"
for i in 0..9 { s += " {i}" }
[s, 7][1]"#,
            "7",
        ),
    ]);
}

#[test]
fn strings() {
    values(&[
        (r#""hello""#, r#""hello""#),
        (r#""""#, r#""""#),
        (r#""a" + "b""#, r#""ab""#),
        (r#""a\tb\n\"c\" \\ \u{1F600}""#, r#""a\tb\n\"c\" \\ 😀""#),
        (r#""{{braces}}""#, r#""{{braces}}""#),
        (r#""""say "hi" """"#, r#""say \"hi\" ""#),
        (r#"r"C:\new\{x}""#, r#""C:\\new\\{{x}}""#),
        ("\"one \\\n  two\"", r#""one   two""#),
        // Control characters are shown escaped.
        (r#""\u{7}""#, r#""\u{7}""#),
    ]);
}

#[test]
fn multi_line_strings_lose_their_indentation() {
    values(&[
        (
            "\"\"\"\n    first\n      second\n    \"\"\"",
            r#""first\n  second""#,
        ),
        ("\"\n  a\n\n  b\n  \"", r#""a\n\nb""#),
        ("r\"\"\"\n  a\\n\n  \"\"\"", r#""a\\n""#),
    ]);
}

#[test]
fn command_words_split_only_the_literal_text() {
    programs(&[
        (r#"cmd"""#, "[]"),
        (
            r#"cmd"  make\t-j{2 + 2}  a\nb ""#,
            r#"["make", "-j4", "a", "b"]"#,
        ),
        (
            r#"let s = "a b"; let empty = ""; cmd"cc -I{s}/include {empty} {s}{s}""#,
            r#"["cc", "-Ia b/include", "", "a ba b"]"#,
        ),
        (
            r#"let flags: List<String> = ["-g", "-DNAME=a b"]; cmd"cc {flags} {[]} -o {["my app", "x"]}""#,
            r#"["cc", "-g", "-DNAME=a b", "-o", "my app", "x"]"#,
        ),
        (
            r#"cmd"echo * 'x' $HOME ; | &&""#,
            r#"["echo", "*", "'x'", "$HOME", ";", "|", "&&"]"#,
        ),
        (r#"cmd"ok {1 // 0}"[0]"#, r#""ok""#),
        (
            r#"let args: ["one", "two", String] = cmd"one {["two"]} {3}"; args"#,
            r#"["one", "two", "3"]"#,
        ),
    ]);
    for text in [
        r#"cmd"pre{["a"]}""#,
        r#"cmd"{["a"]}post""#,
        r#"cmd"{["a"]}{1}""#,
    ] {
        let shown = failure(text);
        assert!(shown.contains("a list needs a word of its own"), "{shown}");
    }
    assert!(failure(r#"cmd"echo {[1, 2]}""#).contains("list of strings"));
}

#[test]
fn interpolation() {
    programs(&[
        (
            "let n = 3\n\"{n} items at {1.5} each: {n * 1.5}, {n > 2}\"",
            r#""3 items at 1.5 each: 4.5, true""#,
        ),
        ("let name = \"zlib\"\n\"lib{name}.so\"", r#""libzlib.so""#),
        (r#""{"in" + "ner"}""#, r#""inner""#),
        (r#""{ 1 + 1 }""#, r#""2""#),
        (
            r#"let s = "é🦀"; ["{s}", s + "", "" + s, "{s}{s}"]"#,
            r#"["é🦀", "é🦀", "é🦀", "é🦀é🦀"]"#,
        ),
        (
            r#"let n = 2 ** 100; "{n}/{false}/{-1.5}""#,
            r#""1267650600228229401496703205376/false/-1.5""#,
        ),
    ]);
}

#[test]
fn comparing_strings() {
    values(&[
        (r#""a" < "b""#, "true"),
        (r#""b" == "b""#, "true"),
        (r#""a" != "b""#, "true"),
        (r#""ab" < "b""#, "true"),
        // Code points, not any locale's order.
        (r#""Z" < "a""#, "true"),
        (r#""é" > "z""#, "true"),
        (r#""a" <= "b" < "c""#, "true"),
    ]);
}

/// Checks each program's value.
fn programs(cases: &[(&str, &str)]) {
    values(cases);
}

#[test]
fn bindings() {
    programs(&[
        ("let x = 2\nx * 3", "6"),
        ("let x = 1\nlet x = x + 1\nx", "2"),
        ("let x: Float = 1\nx", "1.0"),
        ("let `let` = 2\n`let` * 2", "4"),
        ("let a = 1; let b = 2; a + b", "3"),
    ]);
}

#[test]
fn mutable_bindings() {
    programs(&[
        ("let mut n = 1\nn += 2\nn *= 3\nn", "9"),
        ("let mut n = 7\nn //= 2\nn", "3"),
        ("let mut f = 1.0\nf += 1\nf", "2.0"),
        (
            "let mut n = 1\nlet before = n\nn := 5\nbefore * 10 + n",
            "15",
        ),
        ("mut deps = 1\ndeps += 1", "{ deps = 2 }"),
        // An outer binding changed inside a block refers to the new value
        // after it, whether or not the block's value is ever computed.
        (
            "let mut n = 1\nlet a = n\nlet _o = { n := 5; b = 1 }\na * 10 + n",
            "15",
        ),
        ("let mut n = 1\nlet m = { n += 1; n * 10 }\nm + n", "22"),
    ]);
}

#[test]
fn an_inferred_type_never_constrains() {
    programs(&[
        // A binding takes the type of whatever is assigned to it.
        ("let mut x = 1\nlet a = x\nx := true\n[a, x]", "[1, true]"),
        ("let mut x = 1\nx += 1.5\nx", "2.5"),
        (
            "let mut found = none\nlet before = found\nfound := 3\n[before, found + 1]",
            "[none, 4]",
        ),
        (
            "let mut s = 1\nlet n = s + 1\ns := \"a\"\ns + \"b{n}\"",
            r#""ab2""#,
        ),
        // Where branches join, it has the union.
        (
            "let mut x = 1\nif 1 < 2 { x := \"a\" }\nmatch x { Int => \"int\"; String => x }",
            r#""a""#,
        ),
        // A compound assignment uses what is known about the value.
        (
            "let mut x = if true { 1 } else { none }\nif x != none { x *= 10 }\nx",
            "10",
        ),
        // In a loop, it has the union over every iteration.
        (
            "let mut found = none\nfor x in [3, 8] { if x > 5 { found := x; break } }\nfound",
            "8",
        ),
        (
            "let mut found = none\nfor x in [3, 8] { if x > 5 { found := x } }\nmatch found { None => 0; Int => found * 2 }",
            "16",
        ),
        (
            "let mut names = []\nfor name in [\"zlib\", \"curl\"] { names += [name] }\nnames",
            r#"["zlib", "curl"]"#,
        ),
        (
            "let mut a = none\nlet mut b = none\nlet mut c = 1\nfor _i in 0..3 { a := b; b := c; c := \"x\" }\n[a, b, c]",
            r#"["x", "x", "x"]"#,
        ),
        (
            "let mut n = 0\nlet mut total = 0.5\nwhile n < 3 { n += 1; total += n }\ntotal",
            "6.5",
        ),
        (
            "let mut s = none\nfor _i in 0..3 { s := if s == none { \"a\" } else { s + \"b\" } }\ns",
            r#""abb""#,
        ),
        (
            "let mut best = none\nfor x in [3, 9, 4] { if best == none or x > best { best := x } }\nbest",
            "9",
        ),
        // Code that never runs, because a value is narrowed to nothing, is
        // not reported: it may be there for what the value is later made.
        ("let x = none\nif x == none { 0 } else { x + 1 }", "0"),
        (
            "let x = none\nif x != none { \"{x.name} {-x} {x[0]}\" } else { \"\" }",
            r#""""#,
        ),
        // A `mut` field's type is its type when its block ends.
        ("{ mut x = 1; let y = x + 1; x := \"a{y}\" }.x", r#""a2""#),
        // An object's fields keep their literal types.
        (
            "let source = { kind = \"git\" }\nmatch source.kind { \"git\" => 1 }",
            "1",
        ),
        (
            "let { kind } = { kind = \"git\" }\nmatch kind { \"git\" => 1 }",
            "1",
        ),
        // A union of objects with the same fields reads like one object.
        (
            "let source = if 1 > 2 { { kind = \"git\" } } else { { kind = \"tar\" } }\nsource.kind",
            r#""tar""#,
        ),
        (
            "let source = if 1 > 2 { { kind = \"git\" } } else { { kind = \"tar\" } }\n{ ...source; url = 1 }",
            r#"{ kind = "tar"; url = 1 }"#,
        ),
        // A replacement fits the field's widened type, and the new field
        // has the new value's type.
        (
            "{ mode = \"debug\"; ...{ mode = \"release\" } }",
            r#"{ mode = "release" }"#,
        ),
        (
            "let o = { ...{ mode = \"debug\" }; mode = \"release\" }\nmatch o.mode { \"release\" => 1 }",
            "1",
        ),
        (
            "let o = { cfg = { jobs = 1 }; ...{ cfg = { jobs = 4 } } }\no.cfg.jobs",
            "4",
        ),
        // A written type pins a binding.
        ("let mut ratio: Float = 1\nratio *= 2\nratio", "2.0"),
    ]);
}

#[test]
fn a_file_with_fields_is_an_object() {
    programs(&[
        ("x = 1; y = x + 1", "{ x = 1; y = 2 }"),
        (
            "width = 3\nheight = 4\narea = width * height",
            "{ width = 3; height = 4; area = 12 }",
        ),
        ("`rust-1.83` = 1", "{ `rust-1.83` = 1 }"),
        ("", "{}"),
        (
            "let unused-but-fine = 1; _x = unused-but-fine",
            "{ _x = 1 }",
        ),
    ]);
}

#[test]
fn blocks() {
    programs(&[
        ("{ let t = 2; t * t }", "4"),
        ("{}", "{}"),
        ("let o = { a = { b = 1 } }\no.a.b", "1"),
        ("let o = { a = 1; b = 2 }\no.b", "2"),
        ("{ { { 1 } } }", "1"),
        ("let x = 2\n{ let y = x * 2; y + 1 }", "5"),
    ]);
}

#[test]
fn spreads() {
    programs(&[
        (
            "let base = { a = 1; b = 2 }\n{ ...base; b = 3 }",
            "{ a = 1; b = 3 }",
        ),
        ("{ ...{ a = 1 }; ...{ a = 2 } }", "{ a = 2 }"),
        ("{ ...{} }", "{}"),
        // A spread replaces a field declared above it, and the name follows.
        (
            "{ hello = 10; ...{ hello = 5 }; bye = hello * 2 }",
            "{ hello = 5; bye = 10 }",
        ),
        ("{ mut n = 1; ...{ n = 5 }; n += 1 }", "{ n = 6 }"),
        // Defaults, then overrides, then something derived from both.
        (
            "let overrides = { version = 2 }\n{ version = 1; ...overrides; url = version * 100 }",
            "{ version = 2; url = 200 }",
        ),
        ("{ x = 1.0; ...{ x = 2.0 } }.x", "2.0"),
    ]);
}

#[test]
fn spreads_of_lists_and_none() {
    programs(&[
        // Each object of a list in turn, a later one replacing an earlier
        // one's field.
        ("{ ...[{ a = 1 }, { b = 2; a = 3 }] }", "{ a = 3; b = 2 }"),
        (
            "let names = [\"zlib\", \"curl\"]\n{ ...for name in names { { $name = \"lib{name}.so\" } } }",
            "{ zlib = \"libzlib.so\"; curl = \"libcurl.so\" }",
        ),
        (
            "let names = [\"a\", \"b\"]\n{ first = 0; ...for name in names { { $name = 1 } }; last = 2 }",
            "{ first = 0; a = 1; b = 1; last = 2 }",
        ),
        (
            "let xs: List<{ a: Int }> = []\n{ ...xs; b = 1 }",
            "{ b = 1 }",
        ),
        (
            "fn f(xs: List<{ a: Int }>) { { ...xs; b = 1 } }\n[f([]), f([{ a = 1 }, { a = 2 }])]",
            "[{ b = 1 }, { a = 2; b = 1 }]",
        ),
        // `none` adds nothing, so an `if` without `else` adds its fields
        // only when its condition holds.
        ("{ ...none; a = 1 }", "{ a = 1 }"),
        (
            "let debug = true\n{ name = \"curl\"; ...if debug { { strip = false } } }",
            "{ name = \"curl\"; strip = false }",
        ),
        (
            "let debug = false\n{ name = \"curl\"; ...if debug { { strip = false } } }",
            "{ name = \"curl\" }",
        ),
        // A field that may be missing is read as possibly `none`.
        (
            "let debug = false\nlet o = { ...if debug { { strip = false } } }\no.strip ?? true",
            "true",
        ),
        // The items are computed, to know their fields, but the fields are
        // not.
        ("{ ...[{ a = 1 // 0 }]; b = 2 }.b", "2"),
        // An item of a type parameter's gives every field it has.
        (
            "fn f<T: { a: Int }>(xs: List<T>) { { ...xs; c = 1 } }\nf([{ a = 1; b = 2 }, { a = 3 }])",
            "{ a = 3; b = 2; c = 1 }",
        ),
        (
            "fn f<T: { a: Int }>(x: T?) { { ...x; c = 1 } }\n[f({ a = 1; b = 2 }), f(none)]",
            "[{ a = 1; b = 2; c = 1 }, { c = 1 }]",
        ),
    ]);
}

#[test]
fn line_breaks() {
    programs(&[
        ("x = 1 +\n  2", "{ x = 3 }"),
        ("x = 2\n  * 3", "{ x = 6 }"),
        ("x = (1\n+ 2)", "{ x = 3 }"),
        ("x = 1 \\ # more\n  + 2", "{ x = 3 }"),
        ("let o = { a = { b = 1 } }\no\n  .a\n  .b", "1"),
        ("let x\n  = 1\nx", "1"),
    ]);
}

#[test]
fn if_expressions() {
    programs(&[
        ("if 1 < 2 { \"yes\" } else { \"no\" }", r#""yes""#),
        (
            "let v = 2\nif v > 5 { 3 } else if v > 1 { 2 } else { 1 }",
            "2",
        ),
        // A missing `else` gives `none`.
        ("if false { 1 }", "none"),
        ("let x = if 1 > 2 { 1 }\nx == none", "true"),
        // A line that starts with `else` continues the `if` above it.
        ("let a = true\nif a {\n  1\n}\nelse {\n  2\n}", "1"),
        (
            "let a = false\nif a {\n  1\n}\nelse if not a {\n  2\n} else { 3 }",
            "2",
        ),
        ("let level = if true { 3 } else { 1 }\nlevel * 2", "6"),
        ("x = if true { 1 } else { 2.5 }", "{ x = 1 }"),
        // Only the branch chosen is computed.
        ("if true { 1 } else { 1 // 0 }", "1"),
        ("if 1 > 2 { 1 // 0 } else { 2 }", "2"),
    ]);
}

#[test]
fn branches_change_bindings() {
    programs(&[
        ("let mut x = 1\nif 1 < 2 { x := 10 }\nx", "10"),
        ("let mut x = 1\nif 1 > 2 { x := 10 }\nx", "1"),
        (
            "let mut x = 1\nif false { x := 10 } else { x += 5 }\nx",
            "6",
        ),
        (
            "let mut x = 1\nif true { if false { x := 2 } else { x := 3 } }\nx",
            "3",
        ),
        (
            "mut total = 0\nif total == 0 { total += 4 }",
            "{ total = 4 }",
        ),
        // A compound assignment uses what is known about the value.
        (
            "let mut x = if true { 1 } else { \"a\" }\nif x is Int { x += 1 }\nx",
            "2",
        ),
        // A value used before a branch keeps it.
        (
            "let mut x = 1\nlet before = x\nif true { x := 2 }\nbefore * 10 + x",
            "12",
        ),
        // An assignment alone leaves the branch lazy, even if its
        // condition could fail. The block is itself unused here.
        (
            "let mut x = 1\nlet _unused = { if 1 // 0 == 1 { x := 2 }; x }\n5",
            "5",
        ),
    ]);
}

#[test]
fn none() {
    values(&[
        ("none", "none"),
        ("none == none", "true"),
        ("let x = if true { 1 } else { none }\nx == none", "false"),
        ("let x: None = none\nx", "none"),
    ]);
}

#[test]
fn is() {
    values(&[
        ("1 is Int", "true"),
        ("1 is Float", "false"),
        ("1.5 is Float", "true"),
        (r#""a" is String | None"#, "true"),
        ("none is None", "true"),
        ("let n = 2\nn is 1 | 2", "true"),
        ("let n = 3\nn is 1 | 2", "false"),
        ("let n = -1\nn is -1", "true"),
        (
            r#"let s = "debug"
s is "debug""#,
            "true",
        ),
        ("not 1 is String", "true"),
    ]);
}

#[test]
fn written_types() {
    programs(&[
        ("let x: Int | String = \"a\"\nx", "\"a\""),
        ("let x: Int? = none\nx", "none"),
        ("let x: \"debug\" | \"release\" = \"debug\"\nx", "\"debug\""),
        ("let xs: List<Int> = [1, 2]\nxs", "[1, 2]"),
        ("let xs: List<Int | String>? = [1, \"a\"]\nxs", "[1, \"a\"]"),
        (
            "let c: { width: Int; height: Int } = { width = 2; height = 3 }\nc.width * c.height",
            "6",
        ),
        ("let a: Any = 1\na is Int", "true"),
        (
            "let a: Any = \"x\"\nif a is String { a + \"!\" } else { \"?\" }",
            "\"x!\"",
        ),
    ]);
}

#[test]
fn typed_record_lists() {
    programs(&[
        (
            r#"let xs: List<{ a: Float; b: Float; label: String }> = [
    { b = 2.5; label = "x"; a = 1 },
    { a = 3.5; b = 4; label = "y" },
]
[xs[0].a, xs[0].b, xs[1].a, xs[1].b, xs[1].label]"#,
            r#"[1.0, 2.5, 3.5, 4.0, "y"]"#,
        ),
        (
            r#"let xs = [{ kind = "git"; url = "src" }, { kind = "local"; path = "/" }]
let ys = [...xs] + [{ kind = "none" }]
let git: "git" = ys[0].kind
let local: "local" = ys[-2].kind
[git, local, ys[0].url, ys[-2].path]"#,
            r#"["git", "local", "src", "/"]"#,
        ),
        (
            r#"let xs: List<{ key: String; active: Bool }> = [
    { key = "a"; active = true },
    { active = false; key = "b" },
]
[xs[0].key, xs[0].active, xs[1].key, xs[1].active]"#,
            "[\"a\", true, \"b\", false]",
        ),
        (
            "let xs: List<{ n: Int }> = [{ n = 1 }, { n = 2; extra = 3 }]\nxs",
            "[{ n = 1 }, { n = 2 }]",
        ),
        (
            "let xs: List<{ n: Float }> = [{ n = 1 }, { n = 2.5 }]\nxs",
            "[{ n = 1.0 }, { n = 2.5 }]",
        ),
        // A list conversion must retain its precedence against a tuple conversion.
        (
            "let xs: List<Float> | [Int, Float] = [1, 2]\nxs",
            "[1, 2.0]",
        ),
    ]);
}

#[test]
fn extra_fields_are_stripped() {
    programs(&[
        (
            "let c: { width: Int } = { width = 2; height = 3 }\nc",
            "{ width = 2 }",
        ),
        // A value always has exactly the fields its type says.
        (
            "let c: { width: Int } = { width = 2; height = 3 }\nfor k, _v in c { k }",
            "[\"width\"]",
        ),
        (
            "let c: { width: Int } = { width = 2; height = 3 }\n{ ...c; depth = 1 }",
            "{ width = 2; depth = 1 }",
        ),
        // Inside lists and other objects too.
        (
            "let xs: List<{ a: Int }> = [{ a = 1; b = 2 }, { a = 3; c = 4 }]\nxs",
            "[{ a = 1 }, { a = 3 }]",
        ),
        (
            "let o: { inner: { a: Int } } = { inner = { a = 1; b = 2 }; other = 3 }\no",
            "{ inner = { a = 1 } }",
        ),
        // Into the member of a union that the object fits best.
        (
            "let s: { kind: \"git\"; url: String } | { kind: \"tar\"; path: String } = { kind = \"tar\"; path = \"p\"; extra = 1 }\ns",
            "{ kind = \"tar\"; path = \"p\" }",
        ),
        // An integer where a float is expected becomes one, anywhere.
        ("let f: Float? = 1\nf", "1.0"),
        ("let p: [Float, Int] = [1, 2]\np", "[1.0, 2]"),
        ("let v: Int | Float = 1\nv", "1"),
        // A changed binding with a written type keeps it.
        (
            "let mut c: { a: Int } = { a = 1 }\nlet before = c\nc := { a = 2; b = 3 }\n[before, c]",
            "[{ a = 1 }, { a = 2 }]",
        ),
        // Stripping computes nothing: the object shares the original's
        // values.
        ("let o: { a: Int } = { a = 1; b = 1 // 0 }\no", "{ a = 1 }"),
        // A field replaced by a spread keeps the new value's own fields.
        (
            "{ ...{ config = { a = 1 } }; config = { a = 2; b = 3 } }",
            "{ config = { a = 2; b = 3 } }",
        ),
    ]);
}

#[test]
fn testing_against_object_and_tuple_types() {
    programs(&[
        (
            "let o = { kind = \"git\"; url = \"u\" }\no is { kind: \"git\" }",
            "true",
        ),
        (
            "let o = { kind = \"git\"; url = \"u\" }\no is { kind: \"tar\" }",
            "false",
        ),
        ("let o = { a = 1 }\no is { b: Int }", "false"),
        ("let a: Any = [1, \"x\"]\na is [Int, String]", "true"),
        ("let a: Any = [1, 2]\na is [Int, String]", "false"),
        ("let a: Any = [1]\na is [Int, String]", "false"),
        (
            "let a: Any = { width = 2; height = 3 }\nmatch a { { width: Int; height: Int } => a.width * a.height; else => 0 }",
            "6",
        ),
        // A test computes only what it needs: the first arm fails on the
        // kind, before the index that would fail.
        (
            "let xs: List<Int> = [1]\nlet o = { kind = \"tar\"; n = xs[5] }\nmatch o { { kind: \"git\"; n: Int } => 1; else => 2 }",
            "2",
        ),
    ]);
}

#[test]
fn objects_in_unions() {
    let union = "let s = if true { { kind = \"git\"; url = \"u\" } } else { { kind = \"tar\"; path = \"p\" } }\n";
    programs(&[
        // A field every member has can be read.
        (&format!("{union}s.kind"), "\"git\""),
        // Comparing a field with a literal narrows the object.
        (
            &format!("{union}if s.kind == \"git\" {{ s.url }} else {{ s.path }}"),
            "\"u\"",
        ),
        (
            &format!("{union}if s.kind != \"git\" {{ s.path }} else {{ s.url }}"),
            "\"u\"",
        ),
        (
            &format!("{union}if s.kind is \"tar\" {{ s.path }} else {{ s.url }}"),
            "\"u\"",
        ),
        // An object type is a `match` arm, and narrows the value.
        (
            &format!(
                "{union}match s {{ {{ kind: \"git\" }} => \"fetch {{s.url}}\"; {{ kind: \"tar\" }} => \"unpack {{s.path}}\" }}"
            ),
            "\"fetch u\"",
        ),
        // Fields are found by name, whatever their order.
        (
            "let s = if false { { a = 1; b = 2 } } else { { b = 3; a = 4 } }\ns.a",
            "4",
        ),
        (
            "let s = if false { { a = 1; b = 2 } } else { { b = 3; a = 4 } }\nlet { a } = s\na",
            "4",
        ),
    ]);
}

#[test]
fn optional_values() {
    let some = "let x = if true { { a = 1 } } else { none }\n";
    let nothing = "let x = if false { { a = 1 } } else { none }\n";
    programs(&[
        (&format!("{some}x?.a"), "1"),
        (&format!("{nothing}x?.a"), "none"),
        (&format!("{nothing}x?.a ?? 0"), "0"),
        (&format!("{some}x?.a ?? 0"), "1"),
        ("let n = if false { 1 } else { none }\nn ?? 5", "5"),
        ("let n = if true { 1 } else { none }\n(n ?? 5) + 1", "2"),
        // The default is only computed when it is needed.
        ("let n = if true { 1 } else { none }\nn ?? 1 // 0", "1"),
        // `??` groups to the right, and binds tighter than a comparison.
        (
            "let a = if false { 1 } else { none }\nlet b = if false { 2 } else { none }\na ?? b ?? 3",
            "3",
        ),
        ("let n = if false { 1 } else { none }\nn ?? 0 == 0", "true"),
        (
            "let n = if false { 1 } else { none }\nif n != none { n } else { -1 }",
            "-1",
        ),
    ]);
}

#[test]
fn definitions() {
    programs(&[
        ("fn double(x: Int) { x * 2 }\ndouble(21)", "42"),
        // A body gives an object of its fields, otherwise its last
        // expression.
        ("fn point() { x = 1; y = 2 }\npoint().y", "2"),
        // A definition can be used before it is declared.
        ("let n = twice(4)\nfn twice(x: Int) { x * 2 }\nn", "8"),
        (
            "fn fact(n: Int): Int { if n <= 1 { 1 } else { n * fact(n - 1) } }\nfact(20)",
            "2432902008176640000",
        ),
        (
            "fn even(n: Int): Bool { if n == 0 { true } else { odd(n - 1) } }\nfn odd(n: Int): Bool { if n == 0 { false } else { even(n - 1) } }\n[even(10), odd(7), even(3)]",
            "[true, true, false]",
        ),
        // A definition is a value.
        ("fn double(x: Int) { x * 2 }\nlet f = double\nf(4)", "8"),
        // A definition reads bindings as they are where it is declared.
        ("let mut n = 1\nfn f() { n }\nn := 2\n[f(), n]", "[1, 2]"),
        // A definition in a loop's body.
        (
            "for i in 0..3 { fn square(n: Int) { n * n }; square(i) }",
            "[0, 1, 4]",
        ),
        (
            "let mut total = 0\nfor i in 0..4 { total += twice(i) }\nfn twice(n: Int) { n * 2 }\ntotal",
            "12",
        ),
        // A definition in an object block is a field of its object.
        ("{ x = 1; fn get() { 5 } }.get()", "5"),
        // A block whose only declarations are definitions gives its last
        // expression.
        ("fn f() { 1 }\nf() + 1", "2"),
    ]);
}

#[test]
fn parameters() {
    programs(&[
        (
            "fn area(width: Int, height: Int = 2) { width * height }\n[area(3), area(3, height = 5), area(width = 4)]",
            "[6, 15, 8]",
        ),
        // A parameter without a default can be given by name.
        ("fn sub(a: Int, b: Int) { a - b }\nsub(b = 1, a = 5)", "4"),
        // A default can read the parameters before it.
        (
            "fn f(a: Int, b = a * 2) { a + b }\n[f(3), f(3, b = 1)]",
            "[9, 4]",
        ),
        (
            "fn sum(...xs: Int) { let mut t = 0\nfor x in xs { t += x }\nt }\n[sum(), sum(1, 2, 3), sum(1, ...[2, 3])]",
            "[0, 6, 6]",
        ),
        // A list of known length fills parameters one by one.
        ("fn add(a: Int, b: Int) { a + b }\nadd(...[1, 2])", "3"),
        // An argument becomes exactly its parameter's type.
        ("fn half(x: Float) { x / 2 }\nhalf(3)", "1.5"),
        (
            "fn name(p: { name: String }) { p }\nlet full = { name = \"zlib\"; version = \"1\" }\nname(full)",
            "{ name = \"zlib\" }",
        ),
    ]);
}

#[test]
fn results() {
    programs(&[
        (
            "fn sign(x: Int) { if x < 0 { return -1 }\nif x == 0 { return 0 }\n1 }\n[sign(-5), sign(0), sign(9)]",
            "[-1, 0, 1]",
        ),
        ("fn f() { return }\n[f()]", "[{}]"),
        // `return` in a loop leaves the loop and the function.
        (
            "fn first-big(xs: List<Int>) { for x in xs { if x > 2 { return x } }\nnone }\n[first-big([1, 5, 7]), first-big([1])]",
            "[5, none]",
        ),
        (
            "fn find(grid: List<List<Int>>) { for row in grid { for x in row { if x < 0 { return x } } }\n0 }\n[find([[1, 2], [3, -4], [-5]]), find([[1]])]",
            "[-4, 0]",
        ),
        (
            "fn count-until(xs: List<Int>) { let mut n = 0\nfor x in xs { if x == 0 { return n }\nn += 1 }\n-1 }\n[count-until([3, 4, 0, 5]), count-until([1])]",
            "[2, -1]",
        ),
        // A declared result is exactly its type.
        ("fn f(): { a: Int } { { a = 1; b = 2 } }\nf()", "{ a = 1 }"),
        ("fn f(): Float { 1 }\nf()", "1.0"),
    ]);
}

#[test]
fn lambdas() {
    programs(&[
        // A parameter takes its type from where the lambda is given…
        (
            "fn apply(f: (Int): Int, x: Int) { f(x) }\napply(x => x + 1, 4)",
            "5",
        ),
        (
            "fn apply(f: ([Int, Int]): Int) { f([1, 2]) }\napply(([a, b]) => a + b)",
            "3",
        ),
        // …otherwise from its first use…
        ("let f = x => x * 2\nf(4)", "8"),
        (
            "let join = (a, b) => a + \", \" + b\njoin(\"x\", \"y\")",
            "\"x, y\"",
        ),
        ("let pick = c => if c { 1 } else { 2 }\npick(true)", "1"),
        // …otherwise each call decides it.
        ("let same = x => x\n[same(3), same(\"a\")]", "[3, \"a\"]"),
        ("let name = x => x.name\nname({ name = 1 })", "1"),
        // The result is inferred.
        ("let f = () => \"a\"\nf() + \"b\"", "\"ab\""),
        // A body can be a block, and `return` leaves it.
        (
            "let f = x => { if x < 0 { return 0 }\nx }\n[f(-1), f(2)]",
            "[0, 2]",
        ),
        // A lambda captures the values of the bindings it reads.
        ("let k = 3\nlet f = x => x * k\nf(2)", "6"),
    ]);
}

/// A chain of `depth` lambdas, each calling the one before twice, given
/// two types: each is checked twice, though there are `2 ** depth` paths
/// to the first. One call of each is never needed, so only one runs.
fn lambda_chain(depth: usize) -> String {
    let mut text = String::from("let f0 = (a, b) => a + b\n");
    for index in 1..depth {
        let before = index - 1;
        text.push_str(&format!(
            "let f{index} = (a, b) => {{ let x = f{before}(a, b)\nlet _y = f{before}(b, a)\nx + x }}\n"
        ));
    }
    let last = depth - 1;
    text.push_str(&format!(
        "let g: (Int, Int): Int = f{last}\nlet h: (Float, Float): Float = f{last}\n[g(1, 1), h(1.0, 1.0)]"
    ));
    text
}

#[test]
fn lambdas_checked_at_each_call() {
    let add = "let add = (a, b) => a + b\n";
    programs(&[
        (
            &format!("{add}[add(1, 2), add(\"a\", \"b\"), add([1], [2])]"),
            "[3, \"ab\", [1, 2]]",
        ),
        // A parameter its first use decides keeps that type.
        (
            "let pair = (x, y) => [x * 2, y]\n[pair(1, \"a\"), pair(2, true)]",
            "[[2, \"a\"], [4, true]]",
        ),
        // It reads the bindings around it as they are where it is made.
        (
            "let k = 10\nlet add = (a, b) => a + b + k\nlet k = \"x\"\n[add(1, 2), k]",
            "[13, \"x\"]",
        ),
        // It is a value: it can be returned, kept in an object, and given to
        // an `escaping` parameter.
        (
            "fn make(n: Int) { (a, b) => a + b + n }\nlet add = make(1)\n[add(1, 2), make(2)(3, 4)]",
            "[4, 9]",
        ),
        (
            "o = { f = (a, b) => a + b }\nr = [o.f(1, 2), o.f(\"a\", \"b\")]\n",
            "{ o = { f = <fn lambda> }; r = [3, \"ab\"] }",
        ),
        (
            &format!(
                "{add}fn keep(escaping f: (Int, Int): Int) {{ f }}\nlet g = keep(add)\ng(3, 4)"
            ),
            "7",
        ),
        // Given where a callable type is written, it takes that type.
        (
            &format!("{add}let f: (String, String): String = add\nf(\"x\", \"y\")"),
            "\"xy\"",
        ),
        (
            "fn make(): (escaping (Int): Int): Int { f => f(3) }\nmake()(x => x * 2)",
            "6",
        ),
        (
            "fn make(b: Bool): (Int): Int { if b { return x => x }\ny => y + 1 }\n[make(true)(1), make(false)(1)]",
            "[1, 2]",
        ),
        (
            &format!("{add}fn apply(f: (Int, Int): Int) {{ f(1, 2) }}\napply(add)"),
            "3",
        ),
        // Lambdas can call lambdas.
        (
            &format!("{add}let twice = x => add(x, x)\n[twice(2), twice(\"ab\")]"),
            "[4, \"abab\"]",
        ),
        // A lambda can be given one.
        (
            &format!("{add}let apply = (f, x) => f(x, x)\n[apply(add, 1), apply(add, \"a\")]"),
            "[2, \"aa\"]",
        ),
        // Each is checked once for each types it is called with, however
        // many calls lead to it.
        (&lambda_chain(15), "[32768, 32768.0]"),
        // Arguments stay lazy.
        ("let first = (a, _b) => a\nfirst(1, 1 // 0)", "1"),
    ]);
}

#[test]
fn trailing_blocks() {
    programs(&[
        (
            "fn retry(times: Int, body: (): Int) { body() * times }\nretry(3) { 7 }",
            "21",
        ),
        (
            "fn each(xs: List<Int>, body: (Int): Int) { for x in xs { body(x) } }\neach([1, 2, 3]) { x => x * 10 }",
            "[10, 20, 30]",
        ),
        (
            "fn fold(xs: List<Int>, start: Int, step: (Int, Int): Int): Int { let mut t = start\nfor x in xs { t := step(t, x) }\nt }\nfold([1, 2, 3], 0) { (a, b) => a + b }",
            "6",
        ),
        // A block given for a parameter that is not a callable is a value.
        (
            "fn configure(_name: String, settings: { port: Int }) { settings.port }\nconfigure(\"web\") { port = 80 }",
            "80",
        ),
    ]);
}

#[test]
fn callables_given_to_call_only_parameters_run_in_place() {
    let each = "fn each(xs: List<Int>, body: (Int): {}) { for x in xs { body(x) } }\n";
    programs(&[
        // A lambda given to a call-only parameter can change the caller's
        // bindings.
        (
            &format!("{each}let mut total = 0\neach([1, 2, 3], x => {{ total += x }})\ntotal"),
            "6",
        ),
        (
            &format!("{each}let mut total = 0\neach([1, 2, 3]) {{ x => total += x }}\ntotal"),
            "6",
        ),
        // A lambda's body can be an assignment, as if in braces.
        (
            &format!("{each}let mut total = 0\neach([1, 2, 3], x => total += x)\ntotal"),
            "6",
        ),
        (
            &format!("{each}let mut last = 0\neach([4, 5], x => last := x * 2)\nlast"),
            "10",
        ),
        (
            "fn twice(body: (): {}) { body()\nbody() }\nlet mut n = 0\ntwice() { n += 1 }\nn",
            "2",
        ),
        // A binding changed in place takes the union of its types, widened.
        (
            &format!("{each}let mut last = none\neach([1, 2]) {{ x => last := x }}\nlast"),
            "2",
        ),
        (
            &format!(
                "{each}let mut found = none\neach([1, 2, 3]) {{ x => if x == 2 {{ found := x }} }}\nfound"
            ),
            "2",
        ),
        // A call-only parameter can be given to another call-only
        // parameter, and its calls still change the caller's bindings.
        (
            &format!(
                "{each}fn each-twice(xs: List<Int>, body: (Int): {{}}) {{ each(xs, body)\neach(xs, body) }}\nlet mut total = 0\neach-twice([1, 2]) {{ x => total += x }}\ntotal"
            ),
            "6",
        ),
        // A function can change its own bindings in place.
        (
            &format!(
                "{each}fn sum(xs: List<Int>) {{ let mut t = 0\neach(xs) {{ x => t += x }}\nt }}\nsum([4, 5])"
            ),
            "9",
        ),
        // A callable that changes nothing is called as any other.
        (
            "fn count(xs: List<Int>, pred: (Int): Bool) { let mut n = 0\nfor x in xs { if pred(x) { n += 1 } }\nn }\ncount([1, 5, 7, 2], x => x > 3)",
            "2",
        ),
        // Nothing runs until something reads what the calls changed.
        (
            &format!("{each}let mut total = 0\neach([1, 2, 1 // 0]) {{ x => total += x }}\n5"),
            "5",
        ),
        // In place, in a loop.
        (
            &format!(
                "{each}let mut total = 0\nfor i in 0..3 {{ each([i, i]) {{ x => total += x }} }}\ntotal"
            ),
            "6",
        ),
        // A callable parameter typed only by its default can be stored.
        (
            "fn f(body = () => 1) { body() }\n[f(), f(body = () => 2)]",
            "[1, 2]",
        ),
        // A function given a callable type with fewer parameters takes the
        // defaults of the others.
        ("fn f(a = 1) { a }\nlet g: (): Int = f\ng()", "1"),
        (
            "fn f(h: (Int): Int, a = 1) { h(a) }\nlet g: ((Int): Int): Int = f\ng(x => x + 5)",
            "6",
        ),
        (
            "o = { b = 3; fn m(a = 1) { a + b } }\nlet g: (): Int = o.m\nr = g()\n",
            "{ o = { b = 3; m = <fn m> }; r = 4 }",
        ),
        // An `escaping` parameter can be stored and returned.
        (
            "fn keep(escaping f: (Int): Int) { f }\nlet g = keep(x => x + 1)\ng(1)",
            "2",
        ),
        // A call-only parameter can take a call-only callable itself, and
        // what it is given runs in place in turn.
        (
            "fn apply(g: ((Int): Int): Int) { g(x => x + 1) }\napply(f => f(2))",
            "3",
        ),
        (
            "let mut total = 0\nfn apply(g: ((Int): Int): Int) { g(x => x + 1) }\napply(f => { total += f(2)\ntotal })\ntotal",
            "3",
        ),
        (
            "fn apply(g: ((Int): Int): Int) { let mut n = 0\nlet r = g(x => { n += x\nx })\n[r, n] }\napply(f => f(2) + f(3))",
            "[5, 5]",
        ),
        (
            "let mut log = 0\nfn apply(g: ((Int): Int): Int) { let mut n = 0\nlet r = g(x => { n += x\nx })\n[r, n] }\nfn outer(h: (Int): Int) { apply(f => f(1) + h(2)) }\nlet r = outer(x => { log += x\nx * 10 })\n[r, log]",
            "[[21, 1], 2]",
        ),
        (
            "fn twice(f: (Int): Int) { f(2) * 100 }\nfn apply(g: ((Int): Int): Int) { let mut n = 0\nlet r = g(x => { n += 1\nx })\n[r, n] }\napply(twice)",
            "[200, 1]",
        ),
        // Such calls stay lazy.
        (
            "let mut total = 0\nfn apply(g: ((Int): Int): Int) { g(x => x + 1) }\napply(f => { total += f(1 // 0)\ntotal })\n5",
            "5",
        ),
        // So can a callable type's parameter marked `escaping`.
        (
            "fn apply(g: (escaping (Int): Int): Int) { g(x => x + 1) }\napply(f => { let h = f\nh(2) })",
            "3",
        ),
    ]);
}

#[test]
fn functions_in_objects() {
    let shape = "shape = {\n    width = 1\n    height = 2\n    fn area() { width * height }\n}\n";
    programs(&[
        // A function in an object reads the fields of the object it is
        // called on, so a copy uses its own.
        (
            &format!("{shape}mine = {{ ...shape; width = 5 }}\nr = [shape.area(), mine.area()]\n"),
            "{ shape = { width = 1; height = 2; area = <fn area> }; mine = { width = 5; height = 2; area = <fn area> }; r = [2, 10] }",
        ),
        // `this` names that object, and a function called from another in
        // the same object is called on it too.
        (
            "o = { a = 3; fn get() { this.a }; fn twice() { get() * 2 } }\nx = [o.twice(), { ...o; a = 10 }.twice()]\n",
            "{ o = { a = 3; get = <fn get>; twice = <fn twice> }; x = [6, 20] }",
        ),
        // Lambdas do not change what `this` is.
        (
            "o = { a = 2; fn f() { let g = () => this.a * 10\ng() } }\nx = { ...o; a = 4 }.f()\n",
            "{ o = { a = 2; f = <fn f> }; x = 40 }",
        ),
        // A function read without being called stays bound to its object.
        (
            "o = { a = 1; fn get() { a } }\nlet f = { ...o; a = 7 }.get\nr = [f(), o.get()]\n",
            "{ o = { a = 1; get = <fn get> }; r = [7, 1] }",
        ),
        // Called from its own block, it reads the fields above it there.
        (
            "o = { a = 1; fn get() { a }; b = get() }\n",
            "{ o = { a = 1; get = <fn get>; b = 1 } }",
        ),
        // An object that loses fields keeps its functions reading the ones
        // they need.
        (
            "o = { a = 1; fn get() { a } }\nlet s: { get: (): Int } = o\nr = s.get()\n",
            "{ o = { a = 1; get = <fn get> }; r = 1 }",
        ),
    ]);
}

#[test]
fn calls_are_lazy() {
    programs(&[
        // An argument the function never needs is never computed.
        ("fn first(a: Int, _b: Int) { a }\nfirst(1, 1 // 0)", "1"),
        // Nor is a field of the result that nothing reads.
        ("fn f() { { a = 1; b = 1 // 0 } }\nf().a", "1"),
        // A call nothing needs never runs.
        ("fn f(): Int { 1 // 0 }\nlet _x = f()\n2", "2"),
    ]);
}

#[test]
fn callables_are_told_apart_by_how_they_are_called() {
    programs(&[
        // By their number of parameters…
        (
            "fn pick(b: Bool) { if b { (n: Int) => n } else { (a: Int, b: Int) => a + b } }\nlet f = pick(false)\nif f is (Int): Int { f(5) } else { f(1, 2) }",
            "3",
        ),
        // …and, for a value that can be anything, only by that and whether
        // they are ordered.
        (
            "let x: Any = (n: Int) => n\n[x is (Never): Any, x is (Never, Never): Any, x is () -> Any]",
            "[true, false, false]",
        ),
        // An ordered callable fits only a pattern that can be ordered; an
        // unordered one fits either.
        (
            "fn f(n: Int) -> { n }\nfn g(n: Int) { n }\nlet x: Any = f\nlet y: Any = g\n[x is (Never): Any, x is (Never) -> Any, y is (Never): Any, y is (Never) -> Any]",
            "[false, true, true, true]",
        ),
        (
            "let x: Any = 1\nmatch x { (Never) -> Any => \"callable\"; Int => \"int\"; else => \"other\" }",
            "\"int\"",
        ),
        // A parameter with a default can be left out.
        (
            "fn f(a: Int, b = 1) { a + b }\nlet x: Any = f\nx is (Never): Any",
            "true",
        ),
        // A callable with no parameters can be called once narrowed, and
        // takes its defaults.
        (
            "fn f(a = 1) { a }\nlet x: Any = f\nif x is (): Any { x() } else { 0 }",
            "1",
        ),
    ]);
}

#[test]
fn conditions_narrow_types() {
    programs(&[
        (
            "let x = if true { 1 } else { none }\nif x != none { x + 1 } else { 0 }",
            "2",
        ),
        (
            "let x = if true { 1 } else { none }\nif x == none { 0 } else { x + 1 }",
            "2",
        ),
        (
            "let x = if false { \"a\" } else { 4 }\nif x is String { x + \"!\" } else { x * 2 }",
            "8",
        ),
        (
            "let x = if true { 1 } else { none }\nx is Int and x > 0",
            "true",
        ),
        (
            "let x = if true { 1 } else { none }\nx == none or x > 0",
            "true",
        ),
        (
            "let x = if true { 1 } else { none }\nif not (x is Int) { 0 } else { x }",
            "1",
        ),
        // After a branch that always leaves a loop, what chose the other
        // holds.
        (
            "let x = if true { 1 } else { none }\nfor _i in [1] { if x == none { break }; x + 1 }",
            "[2]",
        ),
    ]);
}

#[test]
fn lists() {
    programs(&[
        ("[1, 2, 3]", "[1, 2, 3]"),
        ("[]", "[]"),
        ("[1, 2,]", "[1, 2]"),
        (r#"[1, "a", none, [true]]"#, r#"[1, "a", none, [true]]"#),
        (
            "let xs = [1, 2]\n[0, ...xs, 3, ...xs]",
            "[0, 1, 2, 3, 1, 2]",
        ),
        ("[1, 2] + [3] + []", "[1, 2, 3]"),
        ("[\n  1,\n  2,\n]", "[1, 2]"),
        ("let xs = [1, 2]\nxs[0] + xs[1]", "3"),
    ]);
}

#[test]
fn indexes_and_slices() {
    values(&[
        ("[1, 2, 3][0]", "1"),
        ("[1, 2, 3][-1]", "3"),
        ("[1, 2, 3][-3]", "1"),
        ("[[1, 2], [3]][0][1]", "2"),
        ("[1, 2, 3, 4][1..3]", "[2, 3]"),
        ("[1, 2, 3, 4][1..=2]", "[2, 3]"),
        ("[1, 2, 3, 4][2..]", "[3, 4]"),
        ("[1, 2, 3, 4][..2]", "[1, 2]"),
        ("[1, 2, 3, 4][..]", "[1, 2, 3, 4]"),
        ("[1, 2, 3, 4][-2..]", "[3, 4]"),
        ("[1, 2, 3, 4][..-1]", "[1, 2, 3]"),
        ("[1, 2, 3, 4][..=-1]", "[1, 2, 3, 4]"),
        ("[1, 2][2..]", "[]"),
        ("[1, 2][1..1]", "[]"),
        ("let r = 1..3\n[1, 2, 3, 4][r]", "[2, 3]"),
        // Strings count code points.
        (r#""héllo"[1]"#, r#""é""#),
        (r#""héllo"[-1]"#, r#""o""#),
        (r#""héllo"[1..3]"#, r#""él""#),
        (r#""héllo"[-3..]"#, r#""llo""#),
        (r#""😀!"[0]"#, r#""😀""#),
    ]);
}

#[test]
fn long_string_reads_preserve_signed_scalar_bounds_across_sources() {
    let first = "pkg/β📦".repeat(200);
    let second = "/📦βpkg".repeat(200);
    let source = format!(
        r#"let a = "{first}"
           let b = "{second}"
           [a[1199], a[-8..=-6], b[-8..=-6], a[0], b[1200..], a[..=-1201], a[0..=-1] == a]"#
    );
    assert_eq!(
        value(&source),
        r#"["📦", "β📦p", "kg/", "p", "", "", true]"#
    );
}

#[test]
fn a_type_error_does_not_expand_every_path_of_a_shared_record() {
    use std::fmt::Write;
    let mut source = String::from("let v0 = { key = \"x\" }\n");
    for i in 0..32 {
        writeln!(source, "let v{} = {{ left = v{i}; right = v{i} }}", i + 1).unwrap();
    }
    source.push_str("let n: Int = v32\nn");
    let report = failure(&source);
    assert!(report.len() < 32_768, "error took {} bytes", report.len());
    assert!(report.contains("left: { left: ") && report.contains('…'));
}

#[test]
fn ranges() {
    values(&[
        ("0..10", "0..10"),
        ("0..=10", "0..=10"),
        ("let n = 3\n0..n + 1", "0..4"),
        ("-2..2", "-2..2"),
    ]);
}

#[test]
fn comparing_lists() {
    values(&[
        ("[1, 2] == [1, 2]", "true"),
        ("[1, 2] == [1, 2.0]", "true"),
        ("[1, 2] != [1, 3]", "true"),
        ("[1, 2] == [1, 2, 3]", "false"),
        ("[] == []", "true"),
        ("[[1], [2]] == [[1], [2]]", "true"),
        (r#"[1, "a"] == [1, "a"]"#, "true"),
        // Lists of different element types can both be empty.
        (r#"[1] == ["a"]"#, "false"),
        // The first difference decides, so later items are not computed.
        ("[1, 1 // 0] == [2, 0]", "false"),
        ("[1, 1 // 0] == [1, 1, 1]", "false"),
    ]);
    assert!(failure("[1 // 0] == [1]").starts_with("error: division by zero"));
}

#[test]
fn in_and_not_in() {
    programs(&[
        ("2 in [1, 2, 3]", "true"),
        ("5 in [1, 2, 3]", "false"),
        ("5 not in [1, 2, 3]", "true"),
        ("2.0 in [1, 2]", "true"),
        ("1 in []", "false"),
        ("[1] in [[0], [1]]", "true"),
        // Items after the one found are not computed.
        ("1 in [1, 1 // 0]", "true"),
        (r#""ell" in "hello""#, "true"),
        (r#""" in "hello""#, "true"),
        (r#""x" not in "hello""#, "true"),
        ("let o = { a = 1 }\n\"a\" in o", "true"),
        ("let o = { a = 1 }\n\"b\" in o", "false"),
        ("let o = { a = 1 // 0 }\n\"a\" in o", "true"),
    ]);
}

#[test]
fn list_literals_keep_their_items_types() {
    programs(&[
        (
            "let xs: List<\"debug\" | \"release\"> = [\"debug\", \"release\"]\nxs",
            "[\"debug\", \"release\"]",
        ),
        ("[1, \"a\"][1] + \"!\"", "\"a!\""),
        ("[1, \"a\"][-2] + 1", "2"),
        ("let [a, b] = [1, \"x\"]\nb + \"{a}\"", "\"x1\""),
        ("let [_a, ...rest] = [1, \"x\", true]\nrest[1]", "true"),
        ("([1] + [\"a\"])[1] + \"!\"", "\"a!\""),
        // Each item keeps its literal type, so a `match` over them is
        // complete.
        (
            "for m in [\"debug\", \"release\"] { match m { \"debug\" => 1; \"release\" => 2 } }",
            "[1, 2]",
        ),
        // A list built up in a loop widens.
        (
            "let mut xs = []\nfor i in 0..3 { xs := xs + [i] }\nxs",
            "[0, 1, 2]",
        ),
    ]);
}

#[test]
fn a_long_list_literal_checks_quickly() {
    let items: Vec<String> = (0..5000).map(|n| format!("\"item {n}\"")).collect();
    let program = format!(
        "let xs = [{}]\nlet mut n = 0\nfor x in xs {{ if x != \"item 3\" {{ n += 1 }} }}\n[n, xs[4999], \"item 7\" in xs]",
        items.join(", ")
    );
    let start = std::time::Instant::now();
    assert_eq!(value(&program), "[4999, \"item 4999\", true]");
    let elapsed = start.elapsed();
    assert!(
        elapsed < std::time::Duration::from_secs(5),
        "took {elapsed:?}"
    );
}

#[test]
fn list_items_are_lazy() {
    programs(&[
        ("[1 // 0, 2][1]", "2"),
        ("let xs = [1 // 0, 2]\nlet ys = xs + [3]\nys[2]", "3"),
        ("let xs = [1, 1 // 0]\n[0, ...xs][1]", "1"),
        ("[1, 1 // 0][..1]", "[1]"),
        ("let _xs = [1 // 0]\n1", "1"),
    ]);
    // An item is computed when the list is shown.
    assert!(failure("[1, 1 // 0]").starts_with("error: division by zero"));
    // An item of an empty list never comes, so nothing is done with it.
    assert!(
        failure("let xs: List<Int> = []\nxs[0] + 1")
            .starts_with("error: this index is out of range")
    );
    // A list literal's length is known, so its items are checked before
    // the program runs.
    assert!(failure("let xs = []\nxs[0] + 1").starts_with("error: this index is out of range"));
}

#[test]
fn match_expressions() {
    programs(&[
        (
            "let x = if true { 1 } else { \"a\" }\nmatch x {\n  Int => x + 1\n  String => 0\n}",
            "2",
        ),
        (
            "let x = if false { 1 } else { \"a\" }\nmatch x { Int => \"int\"; String => x + \"!\" }",
            r#""a!""#,
        ),
        (
            "let mode = if false { \"debug\" } else { \"release\" }\nmatch mode { \"debug\" => 1; \"release\" => 2 }",
            "2",
        ),
        (
            "let x = if true { 3 } else { none }\nmatch x { None => 0; Int => x * 2 }",
            "6",
        ),
        // The first arm that takes the value wins.
        (
            "n = 2\nkind = match n { 1 | 2 => \"small\"; else => \"big\" }",
            "{ n = 2; kind = \"small\" }",
        ),
        (
            "n = 7\nkind = match n { 1 | 2 => \"small\"; Int => \"big\" }",
            "{ n = 7; kind = \"big\" }",
        ),
        (
            "b = true\nx = match b { true => 1; false => 0 }",
            "{ b = true; x = 1 }",
        ),
        // Only the arm chosen is computed.
        (
            "n = 1\nx = match n { 1 => 10; else => 1 // 0 }",
            "{ n = 1; x = 10 }",
        ),
        // An arm ruled out only by a literal type that was inferred runs
        // for nothing, but is not warned about: the code is ready for
        // whatever the value is made later.
        (
            "let n = 5\nmatch n { 1 | 2 => \"low\"; else => \"high\" }",
            r#""high""#,
        ),
        ("let n = 5\nmatch n { 1 | 2 => n * 10; else => 0 }", "0"),
        // Every value the matched value can have is handled.
        ("let n = 5\nmatch n { 5 => \"five\" }", r#""five""#),
        // A literal pattern takes only its own kind of value.
        (
            "f = 1.0\nx = match f { Float => \"float\" }",
            "{ f = 1.0; x = \"float\" }",
        ),
    ]);
}

#[test]
fn match_arms_change_bindings() {
    programs(&[
        (
            "let mut total = 0\nlet x = if true { 1 } else { \"a\" }\nmatch x { Int => { total += x }; String => { total := 100 } }\ntotal",
            "1",
        ),
        (
            "let mut total = 0\nlet x = if false { 1 } else { \"a\" }\nmatch x { Int => { total += x }; else => {} }\ntotal",
            "0",
        ),
        (
            "mut n = 0\nlet x = if true { 3 } else { none }\nmatch x {\n  None => {}\n  Int => { n := x * 10 }\n}",
            "{ n = 30 }",
        ),
    ]);
}

#[test]
fn for_collects_a_list() {
    programs(&[
        ("for x in [1, 2, 3] { x * 2 }", "[2, 4, 6]"),
        ("for x in [] { x }", "[]"),
        ("for i in 0..4 { i }", "[0, 1, 2, 3]"),
        ("for i in 0..=2 { i }", "[0, 1, 2]"),
        ("for i in 3..1 { i }", "[]"),
        (r#"for c in "héllo" { c }"#, r#"["h", "é", "l", "l", "o"]"#),
        (r#"for i, x in ["a", "b"] { "{i}{x}" }"#, r#"["0a", "1b"]"#),
        (
            r#"let o = { a = 1; b = 2 }
for key, value in o { "{key}={value}" }"#,
            r#"["a=1", "b=2"]"#,
        ),
        ("for i in 0..6 if i % 2 == 0 { i }", "[0, 2, 4]"),
        (
            "let names = for x in [1, 2] { \"n{x}\" }\nnames[1]",
            r#""n2""#,
        ),
        ("for x in [1] { { a = x } }", "[{ a = 1 }]"),
        // A body that gives `{}` collects nothing: the loop gives `{}`.
        ("let mut t = 0\nfor x in [1, 2] { t += x }", "{}"),
        (
            "let mut t = 0\nlet r = for x in [1, 2] { t += x }\n[r, t]",
            "[{}, 3]",
        ),
        ("let mut n = 0\nwhile n < 3 { n += 1 }", "{}"),
        // A body that always leaves gives nothing to collect.
        ("for _x in [1, 2] { break }", "[]"),
    ]);
}

#[test]
fn break_and_continue() {
    programs(&[
        (
            "for x in [1, 2, 3, 4, 5] { if x == 2 { continue }; if x == 4 { break }; x * 10 }",
            "[10, 30]",
        ),
        ("for _x in [1, 2] { break }", "[]"),
        (
            "for x in [1, 2, 3] { if x > 1 { break } else { x } }",
            "[1]",
        ),
        (
            "let mut t = 0\nfor x in [1, 2, 3] { match x { 2 => { continue }; else => {} }; t += x }\nt",
            "4",
        ),
        // `break` leaves the innermost loop.
        (
            "let mut pairs = 0\nfor i in 0..4 { for j in 0..4 { if j > i { break }; pairs += 1 } }\npairs",
            "10",
        ),
    ]);
}

#[test]
fn loops_change_bindings() {
    programs(&[
        (
            "let mut total = 0\nfor x in [1, 2, 3] { total += x }\ntotal",
            "6",
        ),
        (
            "mut total = 0\nfor x in [1, 2] { total += x }",
            "{ total = 3 }",
        ),
        (
            "let mut n = 10\nlet mut steps = 0\nwhile n > 1 {\n  if n % 2 == 0 { n := n // 2 } else { n := 3 * n + 1 }\n  steps += 1\n}\nsteps",
            "6",
        ),
        ("let mut n = 0\nwhile false { n += 1 }\nn", "0"),
        // A condition can change a binding itself, before it decides.
        (
            "let mut n = 3\nlet mut runs = 0\nwhile ({ n -= 1; n > 0 }) { runs += 1 }\n[n, runs]",
            "[0, 2]",
        ),
        (
            "let mut s = \"\"\nfor c in \"abc\" { s := c + s }\ns",
            r#""cba""#,
        ),
        // A value given before `break` is the one the loop ends with.
        (
            "let mut last = 0\nfor x in [1, 2, 3] { last := x; if x == 2 { break }; last := 0 }\nlast",
            "2",
        ),
        (
            "let mut count = 0\nfor row in [[1, 2], [3], []] { for x in row { count += x } }\ncount",
            "6",
        ),
        // A loop gives a value and changes bindings at once.
        (
            "let mut total = 0\nlet squares = for i in 0..3 { total += i; i * i }\nsquares + [total]",
            "[0, 1, 4, 3]",
        ),
        // A value used before a loop keeps it.
        (
            "let mut n = 1\nlet before = n\nfor _x in [1, 2] { n *= 10 }\nbefore + n",
            "101",
        ),
    ]);
}

#[test]
fn loops_are_lazy() {
    programs(&[
        // Items, and the values the body gives, are computed only if used.
        (
            "let mut last = 0\nfor x in [1, 1 // 0, 3] { last := x }\nlast",
            "3",
        ),
        ("for _x in [1 // 0, 2] { 5 }", "[5, 5]"),
        ("(for x in [1, 2] { 10 // (x - 1) })[1]", "10"),
        // A loop nothing needs never runs, however long it would.
        ("let mut n = 0\nwhile true { n += 1 }\n5", "5"),
        // A filter that would fail on a skipped item is never computed.
        (
            "let mut total = 0\nfor x in [1, 2] if x > 1 { total += 10 // (x - 1) }\ntotal",
            "10",
        ),
    ]);
}

#[test]
fn filters_and_conditions_narrow_types() {
    programs(&[
        ("for x in [1, none, 3] if x != none { x * 2 }", "[2, 6]"),
        (
            "let mut x = if true { 3 } else { none }\nlet mut n = 0\nwhile x != none { n += x; x := none }\nn",
            "3",
        ),
    ]);
}

#[test]
fn arithmetic_reductions_preserve_bounds_promotion_and_failure_order() {
    programs(&[
        (
            "let mut n = 9\nfor i in 4..4 { n += 10 // (i - 4) }\nn",
            "9",
        ),
        ("let mut n = 0\nfor i in 4..=4 { n += i }\nn", "4"),
        (
            "let mut n = 0\nfor i in 9223372036854775806..=9223372036854775807 { n += i }\nn",
            "18446744073709551613",
        ),
        (
            "let mut n = 0\nfor i in 9223372036854775807..=9223372036854775808 { n += i }\nn",
            "18446744073709551615",
        ),
        (
            "let mut n = 1\nfor i in 1..=25 { n *= i }\nn",
            "15511210043330985984000000",
        ),
        ("let mut n = 0\nfor i in -5..=5 { n += i % 3 }\nn", "12"),
        (
            "try { let mut n = 0; for i in 0..10 { n += 1 // (i - 4) }; n } catch 99",
            "99",
        ),
    ]);
    let seed = failure("let mut n = 1 // 0\nfor i in 0..8 { n += 1 // i }\nn");
    assert!(seed.contains("input:1:18"), "{seed}");
    let early = failure("let mut n = 0\nfor i in 0..8 { n += 1 // (i - 2) }\nn");
    assert!(
        early.contains("input:2:28") && early.contains("input:2:17"),
        "{early}"
    );
    let last = failure("let mut n = 0\nfor i in 0..3 { n += 1 // (i - 2) }\nn");
    assert!(
        last.contains("input:2:28") && !last.contains("input:2:17"),
        "{last}"
    );
}

#[test]
fn long_loops_do_not_overflow_the_stack() {
    // Each iteration's value refers to the one before, so computing the
    // last computes a chain as long as the loop.
    programs(&[
        (
            "let mut total = 0\nfor i in 0..200000 { total += i }\ntotal",
            "19999900000",
        ),
        (
            "let mut o = { v = 0 }\nfor _i in 0..200000 { o := { v = o.v + 1 } }\no.v",
            "200000",
        ),
        ("let mut n = 0\nwhile n < 200000 { n += 1 }\nn", "200000"),
        ("let xs = for i in 0..200000 { i }\nxs[-1]", "199999"),
    ]);
}

#[test]
fn destructuring() {
    programs(&[
        (
            "let pkg = { name = \"zlib\"; version = 2 }\nlet { name; version } = pkg\n\"{name} {version}\"",
            r#""zlib 2""#,
        ),
        ("let { name } = { name = 1; other = 2 }\nname", "1"),
        (
            "let [first, ...rest] = [1, 2, 3]\n[first, rest]",
            "[1, [2, 3]]",
        ),
        ("let [a, b] = [1, 2]\na + b", "3"),
        ("let [...all] = [1, 2]\nall", "[1, 2]"),
        ("let [a, ...rest] = [1]\n[a] + rest", "[1]"),
        ("let [[a, b], [c]] = [[1, 2], [3]]\na + b + c", "6"),
        ("let [{ x }] = [{ x = 4 }]\nx", "4"),
        ("for [a, b] in [[1, 2], [3, 4]] { a * b }", "[2, 12]"),
        (
            "let pairs = [{ k = \"a\"; v = 1 }]\nfor { k; v } in pairs { \"{k}{v}\" }",
            r#"["a1"]"#,
        ),
        ("for i, [a] in [[5], [6]] { i + a }", "[5, 7]"),
        // The names are declared after the value, so it uses older ones.
        (
            "let a = 1\nlet b = 2\nlet [a2, b2] = [b, a]\n[a2, b2]",
            "[2, 1]",
        ),
    ]);
}

#[test]
fn destructuring_is_lazy() {
    programs(&[
        // A length that is not known before the program runs is checked
        // only when a name is needed.
        ("let xs: List<Int> = [1, 2, 3]\nlet [_a, _b] = xs\n5", "5"),
        ("let [_x, ...more] = [1 // 0, 2]\nmore", "[2]"),
        ("let { a } = { a = 1; b = 1 // 0 }\na", "1"),
    ]);
}

#[test]
fn values_nobody_needs_are_never_computed() {
    programs(&[
        ("{ a = 1; b = 1 // 0 }.a", "1"),
        ("let o = { a = 1 // 0; b = 2 }\n{ ...o; a = 3 }.b", "2"),
        ("let o = { a = 1 // 0; b = 2 }\no.b", "2"),
        // `_` marks a binding as deliberately unused.
        ("let _x = 1 // 0\n2", "2"),
    ]);
    // A field is computed when the object is shown.
    assert!(failure("{ a = 1 // 0 }").starts_with("error: division by zero"));
}

#[test]
fn nesting_up_to_the_limit_evaluates() {
    // Checking takes five units of its budget for each of the parentheses,
    // the negation and the innermost literal.
    let pairs = (MAX_CHECK_DEPTH - 5) / 10;
    let text = format!("{}1{}", "(-".repeat(pairs), ")".repeat(pairs));
    let expected = if pairs.is_multiple_of(2) { "1" } else { "-1" };
    assert_eq!(value(&text), expected);
    // Up to the parser's limit, checking may refuse it instead, once.
    let pairs = (MAX_NESTING as usize - 2) / 2;
    let text = format!("{}1{}", "(-".repeat(pairs), ")".repeat(pairs));
    let rendered = failure(&text);
    assert_eq!(rendered.matches("error:").count(), 1, "{rendered}");
    assert!(rendered.starts_with("error: this expression is nested too deeply to check"));
}

#[test]
fn deep_nesting_of_every_kind_is_refused_without_overflowing() {
    // Each kind of expression, nested to the parser's limit and beyond it,
    // is refused once, by the parser or by checking, which keeps to the
    // stack of a test's thread.
    type Form = (&'static str, fn(usize) -> String);
    let forms: [Form; 20] = [
        ("blocks", |n| format!("{}1{}", "{".repeat(n), "}".repeat(n))),
        ("lambdas", |n| {
            format!("{}1{}", "(x => ".repeat(n), ")".repeat(n))
        }),
        ("ifs", |n| {
            format!("{}1{}", "if true { ".repeat(n), " } else { 2 }".repeat(n))
        }),
        ("else ifs", |n| {
            format!(
                "x = if true {{ 1 }} {}else {{ 2 }}",
                "else if true { 1 } ".repeat(n)
            )
        }),
        ("lists", |n| format!("{}1{}", "[".repeat(n), "]".repeat(n))),
        ("calls", |n| {
            format!(
                "fn f(x: Any): Any {{ x }}\n{}1{}",
                "f(".repeat(n),
                ")".repeat(n)
            )
        }),
        ("lambdas given to calls", |n| {
            format!(
                "fn f(g: (Int): Int): Int {{ g(1) }}\n{}1{}",
                "f(x => ".repeat(n),
                ")".repeat(n)
            )
        }),
        ("trailing blocks", |n| {
            format!(
                "fn f(g: (): Int): Int {{ g() }}\n{}1{}",
                "f() { ".repeat(n),
                " }".repeat(n)
            )
        }),
        ("matches", |n| {
            format!("{}1{}", "match 1 { else => ".repeat(n), " }".repeat(n))
        }),
        ("objects", |n| {
            format!("{}1{}", "{ a = ".repeat(n), " }".repeat(n))
        }),
        ("fields with computed keys", |n| {
            format!("{}1{}", "{ [".repeat(n), "] = 1 }".repeat(n))
        }),
        ("list types", |n| {
            format!("let x: {}Int{} = []\nx", "List<".repeat(n), ">".repeat(n))
        }),
        ("object types", |n| {
            format!("let x: {}Int{} = 1\nx", "{ a: ".repeat(n), " }".repeat(n))
        }),
        ("loops", |n| {
            format!("{}1{}", "for i in [1] { ".repeat(n), " }".repeat(n))
        }),
        ("tests of types", |n| {
            format!(
                "let x: Any = 1\nx is {}Int{}",
                "List<".repeat(n),
                ">".repeat(n)
            )
        }),
        ("typeof", |n| format!("{}1", "typeof ".repeat(n))),
        ("typed values", |n| {
            format!("type A = Any\n{}1{}", "A{ ".repeat(n), " }".repeat(n))
        }),
        ("generic calls", |n| {
            format!(
                "fn f<T>(x: T): T {{ x }}\n{}1{}",
                "f(".repeat(n),
                ")".repeat(n)
            )
        }),
        ("interpolations", |n| {
            format!("{}1{}", "\"{".repeat(n), "}\"".repeat(n))
        }),
        ("ascriptions", |n| {
            format!("{}1{}", "(".repeat(n), ": Int)".repeat(n))
        }),
    ];
    for (name, form) in forms {
        for depth in [MAX_NESTING as usize, 2 * MAX_NESTING as usize] {
            let rendered = failure(&form(depth));
            assert_eq!(
                rendered.matches("nested too deeply").count(),
                1,
                "{name} {depth} deep:\n{rendered}"
            );
            assert_eq!(
                rendered.matches("error:").count(),
                1,
                "{name} {depth} deep:\n{rendered}"
            );
        }
    }
}

/// Of names as close as each other to one that is not defined, the first
/// in order is offered, every time: they were offered in the order of a
/// map, which each run orders differently.
#[test]
fn a_likely_typo_is_offered_the_same_name_every_time() {
    for _ in 0..20 {
        let shown = failure("fn f1(x: Int) { x }\nfn f3(x: Int) { x }\nf2(1)");
        assert!(
            shown.contains("a binding with a similar name exists: `f1`"),
            "{shown}"
        );
    }
}

#[test]
fn long_chains_of_operators_do_not_nest() {
    // A chain of operators that group to the left nests no deeper than one
    // operation, however long it is, as generated code can make it.
    const TERMS: usize = 5000;
    let sum = vec!["1"; TERMS].join(" + ");
    let all = vec!["x"; TERMS].join(" and ");
    let any = vec!["x"; TERMS].join(" or ");
    let mixed = vec!["2 * 3 - 1"; TERMS].join(" + ");
    programs(&[
        (&sum, &TERMS.to_string()),
        (&format!("x = {sum}"), &format!("{{ x = {TERMS} }}")),
        (&format!("fn f(): Int {{ {sum} }}\nf()"), &TERMS.to_string()),
        (&format!("\"{{{sum}}}\""), &format!("\"{TERMS}\"")),
        (&format!("let x = true\n{all}"), "true"),
        (&format!("let x = false\n{any}"), "false"),
        (
            &format!(
                "let x: Int | None = 1\nif x != none and {all_ints} {{ x }} else {{ 0 }}",
                all_ints = vec!["x > 0"; TERMS].join(" and ")
            ),
            "1",
        ),
        (&mixed, &(5 * TERMS).to_string()),
    ]);
    // A hundred thousand terms take no more of the stack.
    let long = vec!["1"; 100_000].join(" + ");
    assert_eq!(value(&long), "100000");
    // Nor do chains of the operators that group to the right.
    let power = vec!["1"; 100_000].join(" ** ");
    assert_eq!(value(&power), "1");
    let defaults = format!(
        "let x: Int? = none\n{} ?? 7",
        vec!["x"; 100_000].join(" ?? ")
    );
    assert_eq!(value(&defaults), "7");
}

#[test]
fn deeper_nesting_is_refused_once_by_every_stage() {
    {
        let text = format!("{}1{}", "(".repeat(100_000), ")".repeat(100_000));
        let rendered = failure(&text);
        assert_eq!(rendered.matches("error:").count(), 1, "{rendered}");
        assert!(rendered.starts_with("error: this expression is nested too deeply"));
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

failures! {
    this_outside_a_definition: "x = this",
    this_in_a_definition_outside_an_object: "fn f() { this }\nf()",
    function_in_an_object_sees_fields_widened: "o = { mode = \"debug\"; fn m() { mode } }\nx = match o.m() { \"debug\" => 1 }",
    call_only_parameter_returned: "fn keep(body: (): Int) { body }",
    function_with_an_extra_call_only_parameter_as_a_narrower_type: "fn f(x: Int, body: (): Int = () => 1) { x + body() }\nlet g: (Int): Int = f\ng(1)",
    call_only_parameter_called_by_a_stored_lambda: "fn g(h: (Int): Int) { let k = x => h(x)\nk(2) }",
    call_only_parameter_given_to_an_escaping_parameter: "fn store(escaping f: (): Int) { f }\nfn g(h: (): Int) { store(h) }",
    stored_lambda_changing_a_binding: "fn store(escaping f: (): Int) { f }\nlet mut n = 0\nlet f = store(() => { n += 1\nn })\nf()",
    in_place_change_runs_when_it_is_read: "fn each(xs: List<Int>, body: (Int): {}) { for x in xs { body(x) } }\nlet mut total = 0\neach([1, 1 // 0]) { x => total += x }\ntotal",
    stored_lambda_with_an_assignment_body: "let mut n = 0\nlet f = x => n += x\nf(1)",
    syntax_error_in_a_lambda_body: "fn each(xs: List<Int>, body: (Int): {}) { for x in xs { body(x) } }\nlet mut total = 0\neach([1], x => total += )\ntotal",
    syntax_error_after_a_lambda_body: "fn each(xs: List<Int>, body: (Int): {}) { for x in xs { body(x) } }\nlet mut total = 0\neach([1], x => total ++ x)\ntotal",
    lambda_storing_a_call_only_parameter: "fn apply(g: ((Int): Int): Int) { g(x => x + 1) }\napply(f => { let h = f\nh(1) })",
    escaping_non_callable_in_a_callable_type: "let t: (escaping Int): Int = x => x",
    escaping_outside_a_callable_type: "let t: (escaping (Int): Int) = 1",
    escaping_and_call_only_callable_types_differ: "fn f(g: (Int): Int) { g(1) }\nlet k: (escaping (Int): Int): Int = f\nk(x => x)",
    callable_type_tested_on_any: "let x: Any = (n: Int) => n\nif x is (Int): Int { x(1) } else { 0 }",
    callables_called_the_same_way: "fn pick(b: Bool) { if b { (n: Int) => n } else { (_s: String) => 1 } }\nlet f = pick(true)\nif f is (Int): Int { f(5) } else { 0 }",
    lambda_called_with_types_its_body_does_not_take: "let add = (a, b) => a + b\nadd(1, \"b\")",
    lambda_given_as_a_type_its_body_does_not_take: "let add = (a, b) => a + b\nlet f: (Int, Bool): Int = add\nf(1, true)",
    lambda_checked_at_each_call_given_to_any: "let add = (a, b) => a + b\nlet f: Any = add\nf",
    lambdas_checked_one_inside_another_too_deeply: &lambda_chain(70),
    lambda_whose_types_keep_growing: "let grow = (g, x) => g(g, [x])\ngrow(grow, 1)",
    one_of_two_lambdas_checked_at_each_call: "let add = (a, b) => a + b\nlet mul = (a, b) => a * b\nlet f = if true { add } else { mul }\nf(1, 2)",
    lambda_checked_at_each_call_inside_an_object_given_a_type: "let add = (a, b) => a + b\nlet o: { f: (Int, Int): Int } = { f = add }\no.f(1, 2)",
    lambda_checked_at_each_call_changed_in_a_loop: "let mut f = (a, b) => a + b\nfor _i in 0..3 { f := (a, b) => a * b }\nf(2, 3)",
    callable_test_on_a_lambda_checked_at_each_call: "let f = if true { (a, b) => a + b } else { 1 }\nmatch f { (Never, Never): Any => \"fn\"; else => \"other\" }",
    lambda_given_to_itself: "let f = (g, n) => g(g, n)\nf(f, 1)",
    mistake_in_a_lambda_checked_at_each_call: "let f = (a, b) => a + c\nf(1, 2)",
    lambda_given_the_wrong_type: "let f = x => x * 2\nf(\"a\")",
    trailing_block_without_a_parameter_for_it: "fn f(x: Int) { x }\nf(1) { 2 }",
    trailing_block_with_parameters_for_a_value: "fn f(x: { a: Int }) { x }\nf() { y => { a = y } }",
    recursion_without_a_result_type: "fn f(n: Int) { f(n + 1) }\nf(0)",
    recursion_without_end: "fn f(n: Int): Int { f(n + 1) }\nf(0)",
    argument_of_the_wrong_type: "fn g(x: Int) { x }\ng(\"a\")",
    too_many_arguments: "fn g(x: Int) { x }\ng(1, 2)",
    missing_arguments: "fn g(x: Int, y: Int) { x + y }\ng()",
    unknown_named_argument: "fn g(count: Int) { count }\ng(cuont = 1)",
    positional_after_named_argument: "fn g(x: Int, y: Int) { x + y }\ng(x = 1, 2)",
    default_given_by_position: "fn g(x: Int, y = 2) { x + y }\ng(1, 2)",
    likely_typo_in_an_object_argument: "fn g(x: { name: String }) { x }\ng({ nmae = \"a\" })",
    spread_of_unknown_length_into_parameters: "let xs: List<Int> = [1, 2]\nfn add(a: Int, b: Int) { a + b }\nadd(...xs)",
    definition_reading_a_binding_changed_after_its_first_use: "let mut n = 1\nlet a = f()\nn := 2\nfn f() { n }\na + n",
    definition_reading_a_binding_declared_after_its_first_use: "let a = f()\nlet y = 2\nfn f() { y }\na",
    definition_changing_an_outer_binding: "let mut t = 0\nfn f() { t += 1 }\nf()",
    parameter_without_a_type: "fn f(x) { x }",
    result_of_the_wrong_type: "fn f(): Int { \"a\" }",
    return_outside_a_function: "let x = return 1",
    return_in_an_expression: "fn f() { let x = return 1\nx }",
    return_from_a_loop_used_as_a_value: "fn f(xs: List<Int>) { let ys = for x in xs { if x > 1 { return x }\nx }\nys }\nf([1])",
    break_in_a_function_in_a_loop: "for _i in [1] { fn g() { break } }",
    calling_a_number: "1(2)",
    definition_declared_twice: "fn f() { 1 }\nfn f() { 2 }\nf()",
    match_on_objects_missing_an_arm: "let s = if true { { kind = \"git\"; url = \"u\" } } else { { kind = \"tar\"; path = \"p\" } }\nmatch s { { kind: \"git\" } => 1 }",
    field_that_not_every_member_has: "let s = if true { { kind = \"git\"; url = \"u\" } } else { { kind = \"tar\"; path = \"p\" } }\ns.url",
    field_of_a_value_that_can_be_none: "let x = if true { { a = 1 } } else { none }\nx.a",
    unknown_type_in_a_list_type: "let x: List<Integer> = []",
    list_without_its_type: "let x: List = []",
    type_that_takes_no_types: "let x: Int<String> = 1",
    several_types_in_parentheses: "let x: (Int, Int) = 1",
    arithmetic_on_any: "let x: Any = 1\nx + 1",
    written_union_is_shown_as_written: "let x: \"debug\" | String = 1",
    multi_line_written_type: "let x: {\n  a: Int\n} = 1",
    lists_told_apart_by_their_items: "let xs: List<Int> | List<String> = [1]\nxs is List<Int>",
    integer_division_by_zero: "1 // (2 - 2)",
    true_division_by_zero: "1 / 0",
    float_division_by_zero: "1.0 % 0.0",
    negative_integer_exponent: "2 ** -1",
    float_overflow: "1e308 * 10",
    float_literal_too_large: "1e400",
    integer_too_large: "2 ** 2 ** 21",
    integer_literal_too_large_for_float: "2 ** 1024 + 0.5",
    zero_to_negative_power: "0.0 ** -1",
    negative_to_fractional_power: "(-8.0) ** 0.5",
    adding_a_boolean: "true + 1",
    ordering_booleans: "true < false",
    negating_a_boolean: "-true",
    comparing_a_number_with_a_boolean: "1 == true",
    syntax_and_type_errors_together: "(true + 1) * (2 +",
    errors_are_reported_once: "(1 +) + true",
    comparing_a_comparison_in_parentheses: "(1 < 2) < 3",
    chain_pointing_both_ways_is_reported_once: "1 < 2 > 0",
    wrong_type_in_a_chain: "1 < true < 3",
    and_on_a_number: "1 and true",
    or_on_two_numbers: "1 or 2",
    not_on_a_number: "not 1",

    // Names.
    unknown_name: "nothing",
    name_with_an_operator_in_it: "let i = 1\ni+1",
    name_that_splits_two_ways: "let total = 1; let count = 2; let total-count = 3\ntotal-count-1",
    misspelled_name: "let total = 1\ntotl + 1",
    name_defined_later: "let a = b\nlet b = 1\na",
    binding_refers_to_the_one_before: "let x = x + 1",

    // Bindings.
    changing_a_let: "let x = 1\nx := 2\nx",
    changing_a_field: "x = 1\nx += 1",
    changing_a_built_in_type: "let n = 1\nInt := n\nn",
    a_function_changing_a_built_in_type: "fn f() { Int := 1 }\nf()",
    changing_a_written_type: "let mut x: Int = 1\nx := true\nx",
    compound_assignment_changing_a_written_type: "let mut count: Int = 1\ncount += 1.5\ncount",
    wrong_annotation: "let x: Bool = 1\nx",
    unknown_type: "let x: Integer = 1\nx",
    field_declared_twice: "x = 1\nx = 2",

    // Blocks and objects.
    unused_value: "1 + 1\n2",
    expression_after_fields: "x = 1\nx + 1",
    line_starting_with_minus: "total = 10\n  - 2",
    missing_field: "let o = { width = 1 }\no.widht",
    field_of_a_number: "let n = 1\nn.x",
    spread_of_a_number: "{ ...1 }",
    spread_changing_a_type: "{ x = 1; ...{ x = true } }",
    field_changing_a_spread_type: "{ ...{ x = 1 }; x = true }",
    use_after_an_assignment_changed_the_type: "let mut count = 3\nlet before = count\ncount := \"three\"\n[before, count - 1]",
    use_after_a_branch_changed_the_type: "let mut port = 80\nif 1 > 2 { port := \"http\" }\nport * 2",
    use_after_a_loop_changed_the_type: "let mut found = none\nfor x in [3, 8] { if x > 5 { found := x } }\nif found { 1 } else { 2 }",
    use_after_an_assignment_that_kept_the_type: "let mut n = 0\nn += 1\n\"a\" + n",
    spread_changing_a_literal_type: "{ mode = \"debug\"; ...{ mode = 3 } }",
    spread_adds_no_names: "{ ...{ a = 1 }; b = a }",
    spread_of_a_list_adds_no_names: "{ ...[{ a = 1 }]; b = a }",
    spread_of_a_list_of_numbers: "{ ...[1, 2] }",
    spread_of_a_list_of_lists: "{ ...[[{ a = 1 }]] }",
    field_above_a_spread_of_a_list_that_can_replace_it: "let more = [{ a = 1 }]\n{ a = 0; ...more }",
    field_above_a_spread_of_a_list_of_a_type_parameter: "fn f<T: { a: Int }>(xs: List<T>) { { b = 1; ...xs } }\nf([{ a = 1; b = 2 }])",

    // Strings.
    adding_a_number_to_a_string: r#""total: " + 1"#,
    comparing_a_string_with_a_number: r#""1" < 2"#,
    interpolating_an_object: "let o = { a = 1 }\n\"{o}\"",
    unknown_string_tag: r#"sh"ls""#,
    unknown_escape_in_a_string: r#""\d+""#,
    subtracting_strings: r#""a" - "b""#,

    // Control flow and types.
    condition_that_is_not_a_bool: "if 1 { 2 }",
    using_a_value_that_may_be_none: "let x = if true { 1 } else { none }\nx + 1",
    narrowing_ends_after_the_branch: "let x = if true { 1 } else { none }\nlet _y = if x != none { x + 1 } else { 0 }\nx + 1",
    changing_a_binding_forgets_its_narrowing: "let mut x = if true { 1 } else { none }\nif x != none { x := none; x + 1 } else { 0 }",
    comparing_with_none_where_it_cannot_be: "1 == none",
    float_as_a_type: "1.5 is 1.5",
    unknown_type_in_is: "1 is Integer",
    interpolated_string_as_a_type: "let a = \"x\"\n\"a\" is \"{a}\"",
    is_after_is: "1 is Int is Bool",

    // Lists and ranges.
    index_out_of_range: "[1, 2][2]",
    index_out_of_range_when_the_program_runs: "let xs: List<Int> = [1, 2]\nxs[2]",
    negative_index_out_of_range: "[1, 2][-3]",
    index_out_of_range_in_a_string: r#""abc"[3]"#,
    huge_index: "[1][2 ** 100]",
    slice_out_of_range: "[1, 2][1..3]",
    slice_ending_before_it_starts: "[1, 2, 3][2..1]",
    index_that_is_a_float: "[1, 2][0.5]",
    index_of_a_number: "let n = 1\nn[0]",
    spreading_a_number_into_a_list: "[...1]",
    adding_a_number_to_a_list: "[1] + 1",
    joining_a_list_and_a_string: r#"[1] + "a""#,
    looking_for_a_string_in_a_list_of_numbers: r#""a" in [1, 2]"#,
    looking_in_a_number: "1 in 2",
    looking_for_a_number_in_a_string: r#"1 in "1""#,
    comparing_ranges: "0..2 == 0..2",
    range_of_floats: "0.5..2",
    range_of_a_range: "1..2..3",

    // `match`.
    match_missing_a_case: "let mode = if true { \"debug\" } else { \"release\" }\nmatch mode { \"debug\" => 1 }",
    match_missing_a_type: "let x = if true { 1 } else { none }\nmatch x { Int => 1 }",
    match_of_a_list_without_else: "match [1] { Int => 1 }",
    match_arm_that_assigns: "let mut n = 0\nmatch n { Int => n += 1 }\nn",
    for_over_a_number: "for x in 5 { x }",
    for_over_an_object_with_one_name: "let o = { a = 1 }\nfor x in o { x }",
    for_over_a_string_with_two_names: r#"for i, c in "ab" { c }"#,
    for_filter_that_is_not_a_bool: "for x in [1] if x { x }",
    while_condition_that_is_not_a_bool: "while 1 { }",
    break_outside_a_loop: "break",
    continue_outside_a_loop: "let x = 1\nif x > 0 { continue }",
    break_in_a_binding: "for x in [1] { let y = if x > 0 { break } else { 1 }; y }",
    break_in_an_operand: "for x in [1] { x + break }",
    break_in_a_filter: "for x in [1] if break { x }",
    loop_that_changes_nothing: "let xs = [1]\nfor x in xs { x + 1 }\n2",
    type_that_grows_in_a_loop: "let mut o = { v = 0 }\nfor _i in 0..3 { o := { v = o } }\no",
    loop_changing_only_its_own_binding: "let mut x = 1\nfor i in [1] { let mut x = 5; x += i; let _y = x }\nx",
    list_pattern_too_short: "let [a, b] = [1, 2, 3]\na + b",
    list_pattern_too_long: "let [a, b, ...rest] = [1]\n[a, b] + rest",
    list_pattern_too_short_when_the_program_runs: "let xs: List<Int> = [1, 2, 3]\nlet [a, b] = xs\na + b",
    object_pattern_missing_a_field: "let { nmae } = { name = 1 }\nnmae",
    object_pattern_of_a_number: "let { a } = 1\na",
    list_pattern_of_a_string: "let [c] = \"a\"\nc",
    mutable_pattern: "let mut [a] = [1]\na",
    pattern_with_a_type: "let [a]: Int = [1]\na",
    pattern_without_let: "mut [a] = [1]",
    rest_before_the_end: "let [...rest, a] = [1]\na",
    narrowing_after_a_branch_that_leaves_forgets_a_changed_binding: "let mut x = if true { 1 } else { none }\n(for _i in [1] { if x == none { break } else { x := none }; x + 1 })[0]",
    narrowing_forgets_a_binding_changed_in_its_condition: "let mut x = if true { 1 } else { none }\nif x is Int and ({ x := none; true }) { x + 1 } else { 0 }",
    match_uses_the_narrowed_type_outside_its_arm: "let x = if true { 1 } else { none }\nlet _y = match x { Int => x; None => 0 }\nx + 1",
}

macro_rules! warnings {
    ($($name:ident: $text:expr,)*) => {
        $(
            #[test]
            fn $name() {
                insta::assert_snapshot!(warned($text));
            }
        )*
    };
}

warnings! {
    question_dot_on_a_value_that_is_never_none: "let x = { a = 1 }\nx?.a",
    default_for_a_value_that_is_never_none: "let x = 1\nx ?? 2",
    unused_local_is_never_computed: "let x = 1 // 0\n2",
    mut_that_never_changes: "let mut x = 1\nx",
    value_overwritten_before_use: "let mut x = 1\nx := 2\nx",
    spread_field_differs_from_outer_name: "let version = 1\nlet base = { version = 2 }\n{ ...base; v = version }",
    spread_field_differs_from_local: "{ let v = 1; ...{ v = 2 }; w = v }",
    value_overwritten_in_a_branch: "let mut x = 1\nif true { x := 2; x := 3 }\nx",
    value_changed_in_a_branch_is_unused: "let mut x = 1\nif true { x := 2 }\n3",
    match_arm_after_every_case: "b = true\nx = match b { true => 1; false => 0; else => 2 }",
    match_arm_of_a_type_the_value_never_has: "n = 1\nx = match n { String => 1; else => 2 }",
    code_after_break: "for x in [1, 2] { break; x }",
    unused_loop_name: "for x in [1, 2] { 0 }",
    match_arm_after_else: "n = 1\nx = match n { else => 1; Int => 2 }",
    warning_in_a_loop_body_checked_twice: "{\n  let version = 1\n  ...{ version = 2 }\n  mut xs = []\n  for _i in [1] { xs += [version] }\n}",
    match_arm_ruled_out_by_a_written_type: "let n: Int = 5\nif n == 5 { match n { 1 => 1; else => 2 } } else { 0 }",
    match_arm_covered_by_the_arms_above: "n = 1\nx = match n { Int => 1; 2 => 2; else => 3 }",
}
