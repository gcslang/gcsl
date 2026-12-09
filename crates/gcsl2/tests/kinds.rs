//! Kinds: `defkind`, definitions written with their kind, and `kind@name`.
//! A kind is a function, and its definitions are declared under their
//! kinded keys and checked against what the kind's body parameter allows.
//! Using a definition of a kind, and properties, are not built yet.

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
const BUILD: &str = "defkind build<R>(_name: String, body: Thunk<R>): R { body() }\n";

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
    // Found through the directory that exports it: using it is what is
    // reported.
    let files = [
        ("/proj/mod.gcsl", ""),
        lib,
        util,
        ("/proj/main.gcsl", "import test@boots from util\ntest@boots"),
    ];
    insta::assert_snapshot!(run_files(&files, "/proj/main.gcsl"));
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

#[test]
fn using_a_definition_of_a_kind_is_not_built() {
    insta::assert_snapshot!(failure(&format!(
        "{TEST}test boots() {{ 1 }}\ntest dev.peios.installerd() {{ 1 }}\nlet lib = {{}}\n[test@boots(), test@dev.peios.installerd, lib.test@boots]"
    )));
}

#[test]
fn a_kind_keyed_on_an_enum_is_not_built() {
    insta::assert_snapshot!(failure(
        "type T = enum\ndefkind T<X: T>(_name: String, member: Type<X>, body: Thunk<Int>) { 1 }\nT::A gcc() { 1 }\n[T::A@gcc]"
    ));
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
fn properties_are_not_built() {
    insta::assert_snapshot!(failure(
        "property timeout(seconds: Int)\n#[timeout(30)]\nfn f(): Int { 1 }\nf()"
    ));
}

#[test]
fn properties_on_members_and_members_written_with_a_kind_are_not_built() {
    insta::assert_snapshot!(failure(
        "type Shape = trait { #[pure] fn area(): Int }\nimpl Int { #[slow] fn twice(): Int { this * 2 }; test check() { 1 } }\n1"
    ));
}
