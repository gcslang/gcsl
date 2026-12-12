//! Kinds: `defkind`, definitions written with their kind, and `kind@name`.
//! A kind is a function, and its definitions are declared under their
//! kinded keys and checked against what the kind's body parameter allows.
//! A block's object holds its definitions, which are not its fields.

use std::sync::Arc;

use gcsl2::diagnostics::{Color, render};
use gcsl2::{MemoryHost, Options, SourceMap, run, run_file};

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

/// The messages of the diagnostics for `text`, which must fail.
fn messages(text: &str) -> Vec<String> {
    let mut sources = SourceMap::new();
    let outcome = run(&mut sources, "input", text);
    assert!(outcome.value.is_none(), "`{text}` should fail");
    outcome
        .diagnostics
        .iter()
        .map(|diagnostic| diagnostic.message.clone())
        .collect()
}

/// Runs the file at `path` of `files`, each a path and its text: its value,
/// or its rendered diagnostics.
fn run_files(files: &[(&str, &str)], path: &str) -> String {
    let host = files.iter().fold(MemoryHost::new(), |host, (path, text)| {
        host.with_file(*path, *text)
    });
    let mut sources = SourceMap::new();
    let outcome = run_file(&mut sources, Arc::new(host), &Options::new(), path.as_ref())
        .expect("the file can be read");
    match outcome.value {
        Some(value) if outcome.diagnostics.is_empty() => value.to_string(),
        _ => render(&outcome.diagnostics, &sources, Color::Never),
    }
}

const TEST: &str = "defkind test<R>(_name: String, body: () -> R) -> R { body() }\n";

#[test]
fn a_thunk_fixes_each_argument_and_shows_the_visible_names() {
    let text = r#"import "inspect"
defkind test(_name: String, body: Thunk<Int>) { body }
test boots({_n}: {_n: Int}, _x: Int, _x: Int) { _x }
let a = test@boots({_n = 1}, 5, 6)
let b = test@boots({_n = 2}, 5, 6)
[inspect.args(a), a(), inspect.identical(a, b)]"#;
    assert_eq!(value(text), "[{ _x = 6 }, 6, false]");
}

#[test]
fn inspecting_a_thunk_widens_errors_from_a_captured_callback() {
    let text = r#"import "inspect"
defkind test(_name: String, body: Thunk<Int>) { body }
type Error::Oops = {}
fn bad(): Int { throw Error::Oops{} }
test open(escaping f: (): Int) { f() }
test known(escaping f: (): Int throws Error::Oops) { f() }
let a = test@open(bad)
let b = test@known(bad)
[inspect.throws(a) == Error, inspect.throws(b) == Error::Oops, try a() catch 7]"#;
    assert_eq!(value(text), "[true, true, 7]");
}
const BUILD: &str = "defkind build<R>(_name: String, body: Thunk<R>): R { body() }\n";

#[test]
fn callable_erases_the_signature_but_keeps_the_function() {
    let text = format!(
        "{TEST}test boots() {{ 4 }}\nfn ordered(x: Int) -> Int {{ x }}\n\
         fn identify(f: Callable): Callable {{ f }}\n\
         let a = identify(test@boots)\nlet b = identify(ordered)\n\
         let c = identify((x: String) => x)\nlet d = identify(x => x)\n\
         let values: List<Any> = [a, b, c, d, 1, none]\n\
         [values.map((x: Any) => x is Callable), a is () -> Any, b is (Never): Any, Callable]"
    );
    assert_eq!(
        value(&text),
        "[[true, true, true, true, false, false], true, false, Callable]"
    );
    assert_eq!(
        value("let x: Callable = () => 7\nif x is (): Any { x() } else { none }"),
        "7"
    );
}

#[test]
fn callable_needs_a_signature_to_call_and_cannot_guess_one_by_type() {
    assert!(!messages("let f: Callable = 1\nf").is_empty());
    assert!(!messages("let f: Callable = () => 1\nf()").is_empty());
    assert!(
        messages("let f: Callable = (x: Int) => x\nf is (String): String")
            .iter()
            .any(|message| message.contains("cannot be decided"))
    );
}

#[test]
fn a_kind_is_a_function_that_can_be_called_directly() {
    assert_eq!(value(&format!("{TEST}test(\"manual\", () => 1 + 1)")), "2");
    assert_eq!(
        value(
            "defkind named(name: String, body: Thunk<Int>): String { \"{name}={body()}\" }\nnamed(\"x\", 6 * 7)"
        ),
        "\"x=42\""
    );
}

#[test]
fn a_kind_can_keep_the_bodies_it_is_given() {
    // Its body parameter is `escaping` whether or not it is written so.
    assert_eq!(
        value(
            "defkind later<R>(_name: String, body: Thunk<R>): List<Thunk<R>> { [body, body] }\nlet kept = later(\"x\", () => 20 + 1)\nkept[0]() + kept[1]()"
        ),
        "42"
    );
    assert_eq!(
        value(
            "defkind later<R>(_name: String, escaping body: Thunk<R>): List<Thunk<R>> { [body] }\nlater(\"x\", () => 2)[0]()"
        ),
        "2"
    );
}

#[test]
fn definitions_of_a_kind_are_declared_and_checked() {
    // Before and after their kind, private, dotted, ordered by their
    // kind's default and unordered by `:`, in a nested block.
    assert_eq!(
        value(&format!(
            "test early() {{ 1 }}\n{TEST}let test private(n: Int): Int {{ n }}\ntest dev.peios.installerd() {{ \"x\" }}\ntest ordered() {{ print(1); 2 }}\ntest calm(): Int {{ 3 }}\nlet inner = {{ test nested() {{ 4 }}; 5 }}\ninner"
        )),
        "5"
    );
}

#[test]
fn a_definition_of_a_kind_is_not_a_field() {
    assert_eq!(
        value(&format!(
            "{TEST}let suite = {{ test boots() {{ 1 }}; size = 2 }}\nsuite"
        )),
        "{ size = 2 }"
    );
}

#[test]
fn a_definition_of_a_kind_and_a_function_of_its_name_coexist() {
    assert_eq!(
        value(&format!(
            "{TEST}test boots() {{ 1 }}\nfn boots(): Int {{ 2 }}\nboots()"
        )),
        "2"
    );
}

#[test]
fn a_kind_is_imported_and_its_definitions_declared_in_another_directory() {
    let files = [
        ("/proj/mod.gcsl", ""),
        (
            "/proj/lib/a.gcsl",
            "defkind test<R>(_name: String, body: () -> R) -> R { body() }\ntest boots() { 1 }\nfn helper(): Int { 3 }",
        ),
        (
            "/proj/main.gcsl",
            "import test, helper from lib\ntest more() { 2 }\nhelper()",
        ),
    ];
    assert_eq!(run_files(&files, "/proj/main.gcsl"), "3");
}

#[test]
fn a_definition_in_one_file_of_a_kind_in_another_of_its_directory() {
    let files = [
        ("/proj/mod.gcsl", ""),
        (
            "/proj/kinds.gcsl",
            "defkind test<R>(_name: String, body: () -> R) -> R { body() }",
        ),
        ("/proj/main.gcsl", "test boots() { 1 }\nx = 2"),
    ];
    assert_eq!(run_files(&files, "/proj/main.gcsl"), "{ x = 2 }");
}

#[test]
fn an_exported_definition_of_a_kind_is_shared_and_not_a_field() {
    let lib = (
        "/proj/lib/a.gcsl",
        "defkind test<R>(_name: String, body: () -> R) -> R { body() }\ntest boots() { 1 }\nx = 1",
    );
    let util = ("/proj/util/a.gcsl", "export test@boots from lib\ny = 2");
    let files = [
        ("/proj/mod.gcsl", ""),
        lib,
        util,
        ("/proj/main.gcsl", "import util\nutil"),
    ];
    assert_eq!(run_files(&files, "/proj/main.gcsl"), "{ y = 2 }");
    // Found through the directory that exports it.
    let files = [
        ("/proj/mod.gcsl", ""),
        lib,
        util,
        (
            "/proj/main.gcsl",
            "import test@boots from util\ntest@boots()",
        ),
    ];
    assert_eq!(run_files(&files, "/proj/main.gcsl"), "1");
    // Shared by its kinded key, so that `import *` takes it.
    let files = [
        ("/proj/mod.gcsl", ""),
        lib,
        util,
        ("/proj/main.gcsl", "import * from util\ntest@boots()"),
    ];
    assert_eq!(run_files(&files, "/proj/main.gcsl"), "1");
}

#[test]
fn export_all_shares_generic_functions_as_names() {
    // A library of kinds, which are generic.
    let files = [
        ("/proj/mod.gcsl", ""),
        (
            "/proj/lib/a.gcsl",
            "defkind test<R>(_name: String, body: () -> R) -> R { body() }\ntest boots() { 1 }\nx = 1",
        ),
        ("/proj/util/a.gcsl", "export * from lib"),
        (
            "/proj/main.gcsl",
            "import util\nimport test, test@boots from util\ntest more() { test@boots() + 1 }\n[util, test@more()]",
        ),
    ];
    assert_eq!(run_files(&files, "/proj/main.gcsl"), "[{ x = 1 }, 2]");
    // A plain generic function.
    let files = [
        ("/proj/mod.gcsl", ""),
        ("/proj/lib/a.gcsl", "fn id<T>(value: T): T { value }\nx = 1"),
        ("/proj/util/a.gcsl", "export * from lib"),
        (
            "/proj/main.gcsl",
            "import util\nimport id from util\n[util, id(3), util.id(\"a\")]",
        ),
    ];
    assert_eq!(
        run_files(&files, "/proj/main.gcsl"),
        "[{ x = 1 }, 3, \"a\"]"
    );
}

#[test]
fn an_unknown_kind_is_reported_with_a_similar_one() {
    insta::assert_snapshot!(failure(&format!("{TEST}tset boots() {{ 1 }}\n2")));
}

#[test]
fn a_name_that_is_not_a_kind_is_reported() {
    insta::assert_snapshot!(failure("fn test(x: Int): Int { x }\ntest boots() { 1 }\n2"));
}

#[test]
fn a_definition_of_an_unordered_kind_cannot_be_ordered() {
    insta::assert_snapshot!(failure(&format!(
        "{BUILD}build app() -> {{ 1 }}\nbuild other() -> Int {{ 1 }}\n2"
    )));
}

#[test]
fn a_definition_of_an_unordered_kind_cannot_do_anything_ordered() {
    insta::assert_snapshot!(failure(&format!("{BUILD}build app() {{ print(1) }}\n2")));
}

#[test]
fn a_definition_made_unordered_by_a_colon_cannot_do_anything_ordered() {
    insta::assert_snapshot!(failure(&format!(
        "{TEST}test calm(): Int {{ print(1); 2 }}\n2"
    )));
}

#[test]
fn a_definition_gives_what_its_kind_takes() {
    insta::assert_snapshot!(failure(
        "defkind build(_name: String, body: Thunk<List<Int>>): Int { body().len() }\nbuild app() { \"no\" }\nbuild ok() { [1] }\nbuild typed(): String { \"x\" }\n2"
    ));
}

#[test]
fn a_kind_takes_a_name_and_a_body() {
    insta::assert_snapshot!(failure(
        "defkind a(_name: Int, body: () -> Int) -> Int { body() }\ndefkind b(_name: String, _body: Int): Int { 1 }\ndefkind c(_name: String): Int { 1 }\ndefkind d(_name: String, body: (Int) -> Int) -> Int { body(1) }\n2"
    ));
}

#[test]
fn a_kind_is_not_named_by_a_dotted_name() {
    insta::assert_snapshot!(failure(
        "defkind dev.test(_name: String, body: () -> Int) -> Int { body() }\n2"
    ));
}

#[test]
fn a_definition_of_a_kind_takes_no_type_parameters() {
    insta::assert_snapshot!(failure(&format!("{TEST}test boots<T>(x: T): T {{ x }}\n2")));
}

#[test]
fn a_definition_of_a_kind_declared_twice_is_reported() {
    insta::assert_snapshot!(failure(&format!(
        "{TEST}test boots() {{ 1 }}\ntest boots() {{ 2 }}\n2"
    )));
}

#[test]
fn an_unknown_definition_of_a_kind_is_reported_with_a_similar_one() {
    insta::assert_snapshot!(failure(&format!("{TEST}test boots() {{ 1 }}\ntest@bots()")));
}

#[test]
fn a_function_is_named_without_fn_at() {
    insta::assert_snapshot!(failure("fn boots(): Int { 2 }\nlet f = fn@boots\nf()"));
    insta::assert_snapshot!(
        "a_function_is_named_without_fn_at_as_a_statement",
        failure("fn boots(): Int { 2 }\nfn@boots()")
    );
}

/// Checks each program's value against the same program written by hand,
/// the definition as a function that calls its kind with its name and a
/// lambda of its body.
fn as_written_by_hand(cases: &[(&str, &str, &str)]) {
    for (kinded, by_hand, expected) in cases {
        assert_eq!(value(kinded), *expected, "`{kinded}`");
        assert_eq!(value(by_hand), *expected, "`{by_hand}`");
    }
}

#[test]
fn a_definition_of_a_kind_is_called_through_its_kind() {
    as_written_by_hand(&[
        (
            "defkind test<R>(_name: String, body: () -> R) -> R { body() }\ntest boots() { 41 + 1 }\ntest@boots()",
            "defkind test<R>(_name: String, body: () -> R) -> R { body() }\nfn boots() -> Int { test(\"boots\", () => 41 + 1) }\nboots()",
            "42",
        ),
        (
            "defkind test<R>(_name: String, body: () -> R) -> R { body() }\ntest add(a: Int, b: Int = 10) { a + b }\n[test@add(2, b = 3), test@add(1)]",
            "defkind test<R>(_name: String, body: () -> R) -> R { body() }\nfn add(a: Int, b: Int = 10) -> Int { test(\"add\", () => a + b) }\n[add(2, b = 3), add(1)]",
            "[5, 11]",
        ),
        (
            "defkind named(name: String, body: Thunk<Int>): String { \"{name}={body()}\" }\nnamed boots() { 6 * 7 }\nnamed dev.peios.installerd() { 1 }\n[named@boots(), named@dev.peios.installerd()]",
            "defkind named(name: String, body: Thunk<Int>): String { \"{name}={body()}\" }\nfn boots(): String { named(\"boots\", () => 6 * 7) }\nfn installerd(): String { named(\"dev.peios.installerd\", () => 1) }\n[boots(), installerd()]",
            "[\"boots=42\", \"dev.peios.installerd=1\"]",
        ),
    ]);
}

#[test]
fn a_kind_decides_whether_and_how_often_a_body_runs() {
    assert_eq!(
        value(
            "defkind twice<R>(_name: String, body: Thunk<R>): List<R> { [body(), body()] }\ntwice boots(n: Int) { n * 2 }\ntwice@boots(4)"
        ),
        "[8, 8]"
    );
    assert_eq!(
        value(
            "defkind skip(_name: String, _body: Thunk<Int>): Int { 0 }\nskip bad() { 1 // 0 }\nskip@bad()"
        ),
        "0"
    );
}

#[test]
fn a_kind_can_keep_a_body_to_run_later() {
    assert_eq!(
        value(
            "defkind later<R>(_name: String, body: Thunk<R>): Thunk<R> { body }\nlater boots(n: Int) { n + 1 }\nlet kept = later@boots(41)\nkept()"
        ),
        "42"
    );
}

#[test]
fn a_definition_of_a_kind_is_a_value() {
    assert_eq!(
        value(&format!(
            "{TEST}test boots(n: Int) {{ n + 1 }}\nlet f = test@boots\n[f(1), [test@boots][0](2)]"
        )),
        "[2, 3]"
    );
}

#[test]
fn a_return_leaves_the_body_of_a_definition_of_a_kind() {
    assert_eq!(
        value(
            "defkind wrap(_name: String, body: Thunk<Int>): List<Int> { [body(), 0] }\nwrap early(n: Int) { if n > 0 { return 1 }; 2 }\n[wrap@early(1), wrap@early(0)]"
        ),
        "[[1, 0], [2, 0]]"
    );
}

#[test]
fn a_failure_in_a_body_is_caught_where_the_kind_calls_it() {
    assert_eq!(
        value(
            "defkind guard(_name: String, escaping body: Thunk<Int>): Int { try body() catch -1 }\nguard bad() { 1 // 0 }\nguard good() { 6 // 2 }\n[guard@bad(), guard@good()]"
        ),
        "[-1, 3]"
    );
    assert_eq!(
        value(&format!(
            "{TEST}test bad() {{ 1 // 0 }}\ntry test@bad() catch 5"
        )),
        "5"
    );
}

#[test]
fn an_ordered_kind_runs_its_ordered_code_before_the_body_it_calls() {
    // The error a run reports first is from what ran first.
    let fail = "fn fail(m: String) -> Int { throw m }\n";
    let first = |text: &str| messages(&format!("{fail}{text}"))[0].clone();
    assert!(
        first(
            "defkind step<R>(name: String, body: () -> R) -> R { fail(\"kind {name}\"); body() }\nstep a() { fail(\"body\") }\nstep@a()"
        )
        .contains("kind a"),
    );
    assert!(
        first(
            "defkind step<R>(name: String, body: () -> R) -> R { let r = body(); fail(\"kind {name}\"); r }\nstep a() { fail(\"body\") }\nstep@a()"
        )
        .contains("body"),
    );
}

#[test]
fn bodies_with_equal_arguments_are_equal() {
    assert_eq!(
        value(
            "defkind keep<R>(_name: String, body: Thunk<R>): Thunk<R> { body }\nkeep k(n: Int) { n }\n[keep@k(1) == keep@k(1), keep@k(1) == keep@k(2)]"
        ),
        "[true, false]"
    );
}

#[test]
fn a_definition_of_a_kind_in_an_object_reads_its_fields() {
    assert_eq!(
        value(&format!(
            "{TEST}let suite = {{ n = 3; test boots() {{ n * 2 }}; twice = test@boots() }}\nsuite.twice"
        )),
        "6"
    );
}

#[test]
fn a_definition_of_a_kind_imported_from_another_directory() {
    let lib = (
        "/proj/lib/a.gcsl",
        "defkind test<R>(_name: String, body: () -> R) -> R { body() }\ntest boots() { 1 }",
    );
    let files = [
        ("/proj/mod.gcsl", ""),
        lib,
        (
            "/proj/main.gcsl",
            "import test, test@boots from lib\ntest more() { test@boots() + 1 }\ntest@more()",
        ),
    ];
    assert_eq!(run_files(&files, "/proj/main.gcsl"), "2");
}

#[test]
fn an_object_holds_the_definitions_its_block_declares() {
    // Read from the object, and from one whose block declares nothing
    // else.
    assert_eq!(
        value(&format!(
            "{TEST}let suite = {{ size = 2; test boots() {{ size + 1 }} }}\nlet only = {{ test alone() {{ 7 }} }}\n[suite.test@boots(), only.test@alone(), only.len()]"
        )),
        "[3, 7, 0]"
    );
}

#[test]
fn a_spread_copies_definitions_which_read_the_copy() {
    // A copy's definitions read its own fields, as its functions do; a
    // declaration after a spread replaces the definition it copied, and a
    // spread after a declaration replaces it.
    assert_eq!(
        value(&format!(
            "{TEST}let suite = {{ size = 2; test boots() {{ size + 1 }} }}\nlet copy = {{ ...suite; size = 10 }}\nlet later = {{ ...suite; test boots() {{ 100 }} }}\nlet earlier = {{ test boots() {{ 100 }}; ...suite }}\nlet nested = {{ size = 4; inner = {{ ...copy }} }}\n[copy.test@boots(), later.test@boots(), earlier.test@boots(), nested.inner.test@boots()]"
        )),
        "[11, 100, 3, 11]"
    );
}

#[test]
fn what_copies_fields_but_not_definitions_gives_an_object_without_them() {
    // A spread of a type parameter's value, a spread of a list of objects,
    // `merge` and `mergeDeep` copy fields only, so reading a definition
    // from what they give is an error, not a fault while it runs.
    let suite = "let suite = { size = 2; test boots() { size + 1 } }\n";
    for read in [
        "fn f<T: Object>(t: T): { ...T; x: Int } { { ...t; x = 1 } }\nf(suite).test@boots()",
        "{ ...[suite] }.test@boots()",
        "{}.merge(suite).test@boots()",
        "suite.mergeDeep({}).test@boots()",
    ] {
        let found = messages(&format!("{TEST}{suite}{read}"));
        assert!(
            found.len() == 1 && found[0].starts_with("there is no definition `test@boots` in"),
            "{read}: {found:?}"
        );
    }
    // A block that spreads a type parameter's value holds its own.
    assert_eq!(
        value(&format!(
            "{TEST}{suite}fn h<T: Object>(t: T) {{ {{ ...t; x = 4; test own() {{ x }} }} }}\nh(suite).test@own()"
        )),
        "4"
    );
}

#[test]
fn no_operation_on_an_object_sees_its_definitions() {
    // Each of these gives what it gives for `{ size = 2 }`, which a plain
    // function in the block would change.
    let operations = "[suite.keys(), suite.values(), suite.entries(), suite.len(), suite == { size = 2 }, [for k, v in suite { [k, v] }], suite.debugString(), o.keys(), o.len(), o.has(key), key in o, suite.pick(\"size\"), suite.omit(\"size\"), suite.mapValues(v => v), suite.filter((_k, _v) => true), suite.merge({}), { ...o }, suite]";
    let with = |declaration: &str| {
        value(&format!(
            "{TEST}let suite = {{ size = 2; {declaration} }}\nlet o: Object = suite\nlet key: String = \"test@boots\"\n{operations}"
        ))
    };
    let expected = "[[\"size\"], [2], [[\"size\", 2]], 1, true, [[[\"size\", 2]]], \"{{ size = 2 }}\", [\"size\"], 1, false, false, { size = 2 }, {}, { size = 2 }, { size = 2 }, { size = 2 }, { size = 2 }, { size = 2 }]";
    assert_eq!(with("test boots() { size + 1 }"), expected);
    // The comparison: a function is a field.
    assert_ne!(with("fn boots(): Int { size + 1 }"), expected);
}

#[test]
fn a_directory_object_holds_its_definitions() {
    let lib_a = (
        "/proj/lib/a.gcsl",
        "defkind test<R>(_name: String, body: () -> R) -> R { body() }\nsize = 1\ntest boots() { size }",
    );
    let lib_b = (
        "/proj/lib/b.gcsl",
        "test other() { 2 }\nlet test hidden() { 3 }",
    );
    let run_main = |main: &str| {
        run_files(
            &[
                ("/proj/mod.gcsl", ""),
                lib_a,
                lib_b,
                ("/proj/main.gcsl", main),
            ],
            "/proj/main.gcsl",
        )
    };
    // Read through the import, and through the directory's object as a
    // value, with the definitions of each of its files. The kind is a
    // function, and so a field.
    assert_eq!(
        run_main("import lib\nlet l = lib\n[lib.test@boots(), l.test@boots(), l.test@other(), l]"),
        "[1, 1, 2, { test = <fn test>; size = 1 }]"
    );
    // A spread of the directory's object copies them, and its definitions
    // read the copy's fields.
    assert_eq!(
        run_main(
            "import lib\nlet suite = { ...lib; size = 5 }\n[suite.test@boots(), suite.test@other()]"
        ),
        "[5, 2]"
    );
    // A private one is not held.
    assert!(
        run_main("import lib\nlet l = lib\nl.test@hidden()")
            .contains("there is no definition `test@hidden`")
    );
    assert!(run_main("import lib\nlib.test@hidden()").contains("declares no"));
    // A directory that exports one shares it, and its object holds it, kept
    // to the fields of the directory that declares it: read through the
    // exporting directory's object, or a spread of it, it reads `lib`'s
    // `size`, as a re-exported function does.
    let util = ("/proj/util/a.gcsl", "export test@boots from lib\ny = 2");
    let through_util = |main: &str| {
        run_files(
            &[
                ("/proj/mod.gcsl", ""),
                lib_a,
                lib_b,
                util,
                ("/proj/main.gcsl", main),
            ],
            "/proj/main.gcsl",
        )
    };
    assert_eq!(
        through_util(
            "import util\nlet u = util\n[util.test@boots(), u.test@boots(), { ...util; size = 5 }.test@boots(), u]"
        ),
        "[1, 1, 1, { y = 2 }]"
    );
}

#[test]
fn definitions_distinguish_otherwise_identical_objects_in_errors() {
    let report = failure(&format!(
        "{TEST}let a = {{ test one() {{ 1 }} }}\nlet b = {{ test two() {{ 1 }} }}\nfn f(c: Bool) {{ if c {{ a }} else {{ b }} }}\nf(true).test@one()"
    ));
    assert!(report.contains("test@one: () -> 1"), "{report}");
    assert!(report.contains("test@two: () -> 1"), "{report}");
}

#[test]
fn an_object_without_the_definition_is_reported() {
    insta::assert_snapshot!(failure(&format!(
        "{TEST}let suite = {{ size = 2; test boots() {{ 1 }} }}\nsuite.test@bots()"
    )));
}

/// An enum, two members, and the kind keyed on it, whose body gives a
/// `Def` of the definition's member.
const TOOLCHAIN: &str = "type Toolchain = enum { [String]: String }
type Toolchain::C = { cc: String }
type Toolchain::Rust = { rustc: String }
type Def<T> = { version: Int; tool: T }
defkind Toolchain<T: Toolchain>(name: String, member: Type<T>, body: Thunk<Def<T>>): { name: String; member: Type<Toolchain>; version: Int } {
    { name = name; member = member; version = body().version }
}
";

#[test]
fn a_kind_keyed_on_an_enum_gives_each_member_its_definitions() {
    assert_eq!(
        value(&format!(
            "{TOOLCHAIN}Toolchain::C gcc() {{ {{ version = 13; tool = Toolchain::C{{ cc = \"gcc\" }} }} }}\nToolchain::Rust stable() {{ {{ version = 1; tool = Toolchain::Rust{{ rustc = \"rustc\" }} }} }}\nToolchain::Rust gcc() {{ {{ version = 2; tool = Toolchain::Rust{{ rustc = \"rustc\" }} }} }}\n[Toolchain::C@gcc(), Toolchain::Rust@stable(), Toolchain::Rust@gcc()]"
        )),
        "[{ name = \"gcc\"; member = Toolchain::C; version = 13 }, { name = \"stable\"; member = Toolchain::Rust; version = 1 }, { name = \"gcc\"; member = Toolchain::Rust; version = 2 }]"
    );
}

#[test]
fn a_kind_keyed_on_an_enum_is_called_as_written_by_hand() {
    as_written_by_hand(&[(
        &format!(
            "{TOOLCHAIN}Toolchain::C gcc(v: Int) {{ {{ version = v; tool = Toolchain::C{{ cc = \"gcc\" }} }} }}\nToolchain::C@gcc(13).version"
        ),
        &format!(
            "{TOOLCHAIN}fn gcc(v: Int): {{ name: String; member: Type<Toolchain>; version: Int }} {{ Toolchain(\"gcc\", Toolchain::C, () => {{ version = v; tool = Toolchain::C{{ cc = \"gcc\" }} }}) }}\ngcc(13).version"
        ),
        "13",
    )]);
}

#[test]
fn a_definition_gives_what_its_member_takes() {
    insta::assert_snapshot!(failure(&format!(
        "{TOOLCHAIN}Toolchain::C gcc() {{ {{ version = 1; tool = Toolchain::Rust{{ rustc = \"r\" }} }} }}\n1"
    )));
}

#[test]
fn a_definition_of_a_keyed_kind_names_a_member_that_is_one() {
    insta::assert_snapshot!(failure(&format!(
        "{TOOLCHAIN}Toolchain::D x() {{ {{ version = 1 }} }}\nToolchain y() {{ {{ version = 1 }} }}\n1"
    )));
}

#[test]
fn an_enum_with_no_kind_keyed_on_it_is_reported() {
    insta::assert_snapshot!(failure(
        "type Shape = enum\ntype Shape::Square = { side: Int }\nShape::Square unit() { 1 }\n1"
    ));
}

#[test]
fn a_kind_keyed_on_a_type_that_is_not_an_enum_is_reported() {
    insta::assert_snapshot!(failure(
        "type Version = distinct String\ndefkind Version(_name: String, body: Thunk<Int>): Int { body() }\n1"
    ));
}

#[test]
fn a_kind_keyed_on_an_enum_takes_its_member() {
    insta::assert_snapshot!(failure(
        "type Toolchain = enum\ndefkind Toolchain<T: Toolchain>(_name: String, body: Thunk<Int>): Int { body() }\ntype Shape = enum\ndefkind Shape<T>(_name: String, _member: Type<T>, body: Thunk<Int>): Int { body() }\ndefkind loose<T: Toolchain>(_name: String, _member: Type<T>, body: Thunk<Int>): Int { body() }\n1"
    ));
}

#[test]
fn a_kind_keyed_on_an_enum_in_another_directory() {
    let files = [
        ("/proj/mod.gcsl", ""),
        (
            "/proj/lib/a.gcsl",
            "type Toolchain = enum { [String]: String }\ntype Toolchain::C = { cc: String }\ndefkind Toolchain<T: Toolchain>(name: String, _member: Type<T>, body: Thunk<Int>): String { \"{name}={body()}\" }\nToolchain::C gcc() { 1 }",
        ),
        (
            "/proj/main.gcsl",
            "import Toolchain, Toolchain::C@gcc from lib\ntype Toolchain::Go = { go: String }\nToolchain::Go stable() { 2 }\nToolchain::C clang() { 3 }\n[Toolchain::C@gcc(), Toolchain::Go@stable(), Toolchain::C@clang()]",
        ),
    ];
    assert_eq!(
        run_files(&files, "/proj/main.gcsl"),
        "[\"gcc=1\", \"stable=2\", \"clang=3\"]"
    );
}

#[test]
fn a_kind_and_its_definitions_keep_their_names_on_import() {
    let files = [
        ("/proj/mod.gcsl", ""),
        (
            "/proj/lib/a.gcsl",
            "defkind test<R>(_name: String, body: () -> R) -> R { body() }\ntest boots() { 1 }",
        ),
        (
            "/proj/main.gcsl",
            "import test as check, test@boots as b from lib\ncheck more() { 2 }\n1",
        ),
    ];
    insta::assert_snapshot!(run_files(&files, "/proj/main.gcsl"));
}

#[test]
fn a_mistake_in_a_definition_of_a_kind_is_reported_as_in_a_function() {
    // The same body, as a definition of `test` and as the function it
    // would be with the kind's body type written on it.
    let body = "{ let x: Int = \"a\"; x + undefined }";
    let kinded = messages(&format!("{TEST}test boots() {body}\n2"));
    let function = messages(&format!("{TEST}fn boots() -> {body}\n2"));
    assert_eq!(kinded, function);
    assert!(!kinded.is_empty());
}

#[test]
fn members_written_with_a_kind_are_not_built() {
    // Properties on members are: see `properties.rs`.
    insta::assert_snapshot!(failure(
        "property pure()\nproperty slow()\ntype Shape = trait { #[pure] fn area(): Int }\nimpl Int { #[slow] fn twice(): Int { this * 2 }; test check() { 1 } }\n1"
    ));
}
