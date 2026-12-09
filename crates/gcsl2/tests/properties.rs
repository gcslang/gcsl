//! Properties: `property timeout(seconds: Int)` declares one, a value of
//! `Property<P>`, and `#[timeout(30)]` puts one on a declaration.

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

const TIMEOUT: &str = "property timeout(seconds: Int)\nproperty repeated tag(name: String)\n";

#[test]
fn a_property_is_a_value_of_its_declaration() {
    // Equal to itself wherever it is read, and usable before it is
    // declared, as a definition is.
    assert_eq!(
        value(&format!(
            "{TIMEOUT}let t = timeout\nlet early = later\nproperty later()\n[t, tag, t == timeout, early]"
        )),
        "[<property timeout>, <property tag>, true, <property later>]"
    );
}

#[test]
fn a_property_is_of_type_property_of_what_reading_it_gives() {
    // `P` is its arguments as an object, or `none`; for a repeated one, a
    // list of them.
    let read = "fn read<P>(_p: Property<P>, fallback: P): P { fallback }\n";
    assert_eq!(
        value(&format!(
            "{TIMEOUT}{read}[read(timeout, {{ seconds = 3 }}), read(timeout, none), read(tag, [{{ name = \"vm\" }}])]"
        )),
        "[{ seconds = 3 }, none, [{ name = \"vm\" }]]"
    );
    assert_eq!(
        value(&format!(
            "{TIMEOUT}{read}let held: {{ seconds: Int }}? = read(timeout, none)\nlet tags: List<{{ name: String }}> = read(tag, [])\n[held, tags]"
        )),
        "[none, []]"
    );
    insta::assert_snapshot!(failure(&format!(
        "{TIMEOUT}{read}let wrong: Int = read(timeout, none)\nwrong"
    )));
}

#[test]
fn a_property_is_a_field_unless_it_is_private() {
    assert_eq!(
        value("let suite = { property slow(); let property quiet(); size = 1 }\nsuite"),
        "{ slow = <property slow>; size = 1 }"
    );
}

#[test]
fn a_property_takes_no_type_parameters() {
    insta::assert_snapshot!(failure("property slow<T>(value: T)\nslow"));
}

#[test]
fn a_property_is_imported_exported_and_read_through_its_directory() {
    let lib_kinds = (
        "/proj/lib/kinds.gcsl",
        "property timeout(seconds: Int)\nproperty repeated tag(name: String = \"x\")",
    );
    let lib_main = ("/proj/lib/main.gcsl", "local = timeout");
    let util = ("/proj/util/a.gcsl", "export timeout from lib\ny = 2");
    let run_main = |main: &str| {
        run_files(
            &[
                ("/proj/mod.gcsl", ""),
                lib_kinds,
                lib_main,
                util,
                ("/proj/main.gcsl", main),
            ],
            "/proj/main.gcsl",
        )
    };
    assert_eq!(
        run_main("import timeout, tag from lib\n[timeout, tag]"),
        "[<property timeout>, <property tag>]"
    );
    assert_eq!(
        run_main("import lib\n[lib.timeout, lib.local == lib.timeout, lib]"),
        "[<property timeout>, true, { timeout = <property timeout>; tag = <property tag>; local = <property timeout> }]"
    );
    assert_eq!(
        run_main("import util\nimport timeout from util\n[util, timeout == util.timeout]"),
        "[{ timeout = <property timeout>; y = 2 }, true]"
    );
}
