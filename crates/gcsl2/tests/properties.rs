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
fn a_property_is_put_on_any_declaration() {
    // A definition of each kind, a binding and a field, a type and a
    // member, an `impl` and its method, a trait's member, and a property;
    // given by position, by name, or left to defaults, repeated ones more
    // than once.
    assert_eq!(
        value(&format!(
            "{TIMEOUT}property retries(count: Int = 3)\nproperty slow()\n#[slow] defkind check<R>(_name: String, body: () -> R) -> R {{ body() }}\n#[timeout(30)] #[tag(\"vm\")] #[tag(name = \"slow\")] #[retries] check boots() {{ 1 }}\n#[retries(count = 5)] fn twice(n: Int): Int {{ n * 2 }}\n#[slow] let local = 1\n#[slow] type Arch = enum {{ [String]: String }}\n#[slow] type Arch::X86 = {{}}\n#[slow] type Shape = trait {{ #[slow] fn area(): Int }}\n#[slow] impl Int {{ #[timeout(1)] fn double(): Int {{ this * 2 }} }}\n#[slow] property later()\nlet suite = {{ #[slow] size = 2; #[timeout(2)] check inner() {{ size }} }}\n[check@boots(), twice(local), 4.double(), suite.check@inner()]"
        )),
        "[1, 2, 8, 2]"
    );
}

#[test]
fn a_propertys_arguments_are_constants() {
    // Literals, `-` before a number, `none`, types and members, a member
    // made of a constant, lists and objects of them, and names of
    // bindings whose values are, wherever they are declared.
    let declarations = "type Arch = enum { [String]: Any }\ntype Arch::X86 = { bits: Int }\nproperty build(arch: Arch, kind: Type<Any>, names: List<String>, offset: Int, meta: { a: Int; b: Float? })\n";
    assert_eq!(
        value(&format!(
            "{declarations}let names = [\"a\", \"b\"]\nlet meta = {{ a = 1; b = none }}\nlet offset = -3\n#[build(Arch::X86{{ bits = 64 }}, List<Int>, names, offset, meta)] fn one(): Int {{ 1 }}\n#[build(arch = Arch::X86{{ bits = 32 }}, kind = Arch, names = [], offset = -1, meta = {{ a = 2; b = 1.5 }})] fn two(): Int {{ 2 }}\none() + two()"
        )),
        "3"
    );
}

#[test]
fn a_constant_declared_in_a_block_is_named_inside_it() {
    // In a function's body and in an object block, through another
    // binding of the block.
    assert_eq!(
        value(
            "property timeout(seconds: Int)\nproperty repeated tag(name: String)\nfn outer(): Int {\n    let limit = 30\n    let names = [\"a\", \"b\"]\n    #[timeout(limit)] fn inner(): Int { names.len() }\n    inner()\n}\nlet suite = { size = 2; let label = \"s\"; #[timeout(size)] #[tag(label)] fn read(): Int { size } }\nouter() + suite.read()"
        ),
        "4"
    );
}

#[test]
fn what_is_not_a_constant_is_reported() {
    let check = "property timeout(seconds: Int)\nproperty named(name: String)\nfn f(): Int { 1 }\n";
    for (name, put) in [
        ("a_call", "#[timeout(f())]"),
        ("an_operator", "#[timeout(1 + 2)]"),
        ("an_interpolated_string", "#[named(\"{1}\")]"),
        (
            "a_binding_declared_mut",
            "let mut changing = 1\nchanging += 1\n#[timeout(changing)]",
        ),
        ("a_binding_whose_value_is_not", "#[timeout(computed)]"),
    ] {
        insta::assert_snapshot!(
            format!("not_a_constant_{name}"),
            failure(&format!(
                "{check}let computed = f()\n{put} fn g(): Int {{ computed }}\ng()"
            ))
        );
    }
    insta::assert_snapshot!(failure(
        "fn f(): Int { 1 }\nproperty timeout(seconds: Int = f())\n1"
    ));
}

#[test]
fn property_arguments_name_the_property_in_errors() {
    for (args, problem) in [
        ("()", "this property is missing"),
        ("(secnds = 3)", "this property has no parameter `secnds`"),
    ] {
        let report = failure(&format!(
            "property timeout(seconds: Int)\n#[timeout{args}] fn f() {{ 1 }}\nf()"
        ));
        assert!(report.contains(problem), "{report}");
        assert!(
            report.contains("`property timeout(seconds: Int)`"),
            "{report}"
        );
    }
}

#[test]
fn a_property_is_checked_as_a_call_of_it_is() {
    let check = "property timeout(seconds: Int)\nproperty slow()\nproperty repeated tag(name: String)\nfn f(): Int { 1 }\n";
    for (name, put) in [
        ("unknown", "#[timeot(30)]"),
        ("a_function", "#[f(30)]"),
        ("wrong_type", "#[timeout(\"long\")]"),
        ("too_many", "#[timeout(30, 40)]"),
        ("no_arguments", "#[timeout]"),
        ("twice", "#[timeout(30)] #[slow] #[timeout(40)]"),
        ("on_a_statement", "#[slow] f()\n"),
    ] {
        insta::assert_snapshot!(
            format!("checked_{name}"),
            failure(&format!("{check}{put} fn g(): Int {{ 1 }}\ng()"))
        );
    }
    // A repeated one can be put more than once.
    assert_eq!(
        value(&format!(
            "{check}#[tag(\"a\")] #[tag(\"b\")] fn g(): Int {{ 1 }}\ng()"
        )),
        "1"
    );
}

#[test]
fn a_constant_is_found_through_imports_and_cycles_are_reported() {
    let lib = (
        "/proj/lib/a.gcsl",
        "property timeout(seconds: Int)\nlimit = 30\nlater = [limit, 40]",
    );
    let run_main = |main: &str| {
        run_files(
            &[("/proj/mod.gcsl", ""), lib, ("/proj/main.gcsl", main)],
            "/proj/main.gcsl",
        )
    };
    assert_eq!(
        run_main(
            "import timeout, limit from lib\nimport lib as jig\n#[timeout(limit)] fn f(): Int { 1 }\n#[jig.timeout(jig.limit)] fn g(): Int { 2 }\nf() + g()"
        ),
        "3"
    );
    let cycle = [
        ("/proj/mod.gcsl", ""),
        (
            "/proj/one.gcsl",
            "property timeout(seconds: Int)\na = b\n#[timeout(a)] fn f(): Int { 1 }",
        ),
        ("/proj/two.gcsl", "b = a"),
    ];
    insta::assert_snapshot!(run_files(&cycle, "/proj/one.gcsl"));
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
