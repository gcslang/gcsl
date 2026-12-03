//! A definition's identity, found from the program checking gives: the
//! same however its file is formatted, commented or ordered, and for each
//! build of it, and different when anything it does changes.
//!
//! Check identities both through the public loader and with definitions
//! lowered in place by `Declared::check_program`.

use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use gcsl2::{Bindings, Load, MemoryHost, Options, Sequential, Stop, View, Want};
use gcsl2_diagnostics::SourceMap;
use gcsl2_runtime::ir::Program;
use gcsl2_runtime::{CodeIdentities, Identity};

/// The program of `text`, checked as a file of a unit of its own. `before`
/// files are added to the sources first, so that the file's number differs
/// from one build to another.
fn program(text: &str, before: usize) -> Arc<Program> {
    program_of(text, before, false)
}

fn program_of(text: &str, before: usize, directory: bool) -> Arc<Program> {
    let mut sources = SourceMap::new();
    for index in 0..before {
        sources.add(format!("other{index}.gcsl"), "1");
    }
    let file = sources.add("main.gcsl", text);
    let parse = gcsl2_syntax::parse(file, text);
    let prelude_file = sources.add("prelude.gcsl", gcsl2_check::PRELUDE);
    let prelude = gcsl2_syntax::parse(prelude_file, gcsl2_check::PRELUDE);
    let mut modules = gcsl2_check::Modules::new();
    let unit = modules.add(gcsl2_check::Unit {
        name: String::new(),
        files: vec![gcsl2_check::UnitFile {
            file,
            parse: parse.clone(),
            prelude: None,
        }],
        parent: None,
        directory,
        declarations: None,
        shared: None,
    });
    let declared = Arc::new(gcsl2_check::Declared::new(
        modules,
        (prelude_file, &prelude),
    ));
    let checked = declared.check_program(unit, file, None);
    let errors: Vec<_> = parse
        .diagnostics()
        .iter()
        .chain(&checked.diagnostics)
        .filter(|diagnostic| diagnostic.is_error())
        .map(|diagnostic| diagnostic.message.clone())
        .collect();
    assert!(errors.is_empty(), "{text}: {errors:?}");
    Arc::new(checked.program.expect("a program with no errors is built"))
}

/// The identity of the one top-level definition named `name` that
/// `identities` finds.
fn definition(identities: &mut CodeIdentities, name: &str) -> Identity {
    let found: Vec<Identity> = identities
        .definitions()
        .into_iter()
        .filter(|(made, _)| &**made == name)
        .map(|(_, identity)| identity)
        .collect();
    assert_eq!(found.len(), 1, "one definition named `{name}`");
    found.into_iter().next().expect("one")
}

/// The identity of the definition `name` of `text`, built after `before`
/// other files.
fn identity(text: &str, name: &str, before: usize) -> Identity {
    definition(&mut CodeIdentities::new(program(text, before)), name)
}

const LINKED: &str =
    "fn double(n: Int): Int { n * 2 }\nfn total(n: Int): Int { double(n) + 3 }\ntotal";

fn loaded_identity(text: &str) -> Identity {
    let files = Arc::new(MemoryHost::new().with_file("/project/mod.gcsl", text));
    let loaded = gcsl2::Program::load_file(
        Load {
            files,
            options: Options::new(),
            module_name: None,
            jobs: &Sequential,
            bindings: Bindings::new(),
        },
        Path::new("/project/mod.gcsl"),
    )
    .unwrap();
    assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
    let program = loaded.program.unwrap();
    let Stop::Finished(Ok(handle)) = program.request(Want::Look(program.root())).run() else {
        panic!("the program gives a callable");
    };
    let Some(View::Callable(callable)) = handle.view() else {
        panic!("the program gives a callable")
    };
    callable.definition().unwrap().identity().clone()
}

#[test]
fn a_definition_checked_by_the_engine_has_its_in_place_identity() {
    let checked = gcsl2::check_definitions(
        &mut SourceMap::new(),
        Arc::new(MemoryHost::new().with_file("/project/mod.gcsl", LINKED)),
        &Options::new(),
        &Sequential,
        Path::new("/project"),
    )
    .unwrap();
    assert_eq!((checked.checked, checked.not_alone), (2, 0));
    assert!(checked.diagnostics.is_empty(), "{:?}", checked.diagnostics);
    let direct = program_of(LINKED, 5, true);
    assert_eq!(
        loaded_identity(LINKED),
        definition(&mut CodeIdentities::new(direct), "total")
    );
    let changed = LINKED.replace("double(n) + 3", "double(n) + 4");
    assert_ne!(loaded_identity(LINKED), loaded_identity(&changed));
}

#[test]
fn a_definition_has_one_identity_in_independent_processes() {
    const PROBE: &str = "GCSL2_TEST_CODE_IDENTITY";
    if let Some(variant) = std::env::var_os(PROBE) {
        let text = if variant == "edited" {
            format!("# A comment\nfn unrelated(): String {{ \"new\" }}\n{LINKED}")
        } else {
            LINKED.to_owned()
        };
        println!("definition identity {:?}", loaded_identity(&text));
        return;
    }
    let run = |variant: &str| {
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "a_definition_has_one_identity_in_independent_processes",
                "--nocapture",
            ])
            .env(PROBE, variant)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .find_map(|line| line.strip_prefix("definition identity "))
            .expect("the child reports the definition's identity")
            .to_owned()
    };
    assert_eq!(run("original"), run("edited"));
}

const BASE: &str = "\
let n = 10
fn g(x: Int): Int { x * 2 }
fn f(y: Int): Int { g(y) + n + 1 }
f(1)
";

#[test]
fn a_definition_has_one_identity_in_every_build() {
    let first = identity(BASE, "f", 0);
    assert_eq!(identity(BASE, "f", 0), first);
    assert_eq!(identity(BASE, "f", 7), first, "with other file numbers");
    assert_ne!(identity(BASE, "g", 0), first);
}

#[test]
fn a_definition_keeps_its_identity_when_its_file_is_reordered_or_grows() {
    let first = identity(BASE, "f", 0);
    // A definition reads a binding as it is where the definition is
    // declared, so `n` stays before `f`.
    let reordered = "\
let other = [1, 2, 3]
let n = 10
fn unrelated(z: String): String { z + \"!\" }
fn f(y: Int): Int { g(y) + n + 1 }
let more = other[0]
fn g(x: Int): Int { x * 2 }
f(1) + more
";
    assert_eq!(identity(reordered, "f", 3), first);
}

#[test]
fn a_definition_keeps_its_identity_whatever_its_comments_and_spacing() {
    let first = identity(BASE, "f", 0);
    let spaced = "\
# The number.
let n = 10   # ten

# Doubles.
fn g(x: Int): Int {
    x * 2
}

fn f(y: Int): Int {
    # Adds.
    g(y) + n + 1
}

f(1)
";
    assert_eq!(identity(spaced, "f", 0), first);
}

#[test]
fn a_definition_changes_its_identity_with_what_it_does() {
    let first = identity(BASE, "f", 0);
    let changed = [
        // A literal.
        ("fn f(y: Int): Int { g(y) + n + 2 }", "f"),
        // An operator.
        ("fn f(y: Int): Int { g(y) + n - 1 }", "f"),
        // An argument it passes.
        ("fn f(y: Int): Int { g(y + 0) + n + 1 }", "f"),
    ];
    for (line, name) in changed {
        let text = BASE.replace("fn f(y: Int): Int { g(y) + n + 1 }", line);
        assert_ne!(identity(&text, name, 0), first, "{line}");
    }
    // A definition it calls.
    let callee = BASE.replace("x * 2", "x * 3");
    assert_ne!(identity(&callee, "f", 0), first, "the definition it calls");
    // A value it captures.
    let captured = BASE.replace("let n = 10", "let n = 11");
    assert_ne!(identity(&captured, "f", 0), first, "the value it captures");
    // A parameter's name changes nothing it does, but its position does.
    let renamed = BASE.replace(
        "fn f(y: Int): Int { g(y) + n + 1 }",
        "fn f(z: Int): Int { g(z) + n + 1 }",
    );
    assert_eq!(identity(&renamed, "f", 0), first, "a parameter renamed");
}

const NESTED: &str = "\
fn h(xs: List<Int>): Int {
    let doubled = for x in xs { x * 2 }
    let first = try doubled[0] catch 0
    let picked = match first {
        0 => 1
        else => first
    }
    let add = (a: Int) => a + picked
    add(1)
}
h([1, 2])
";

#[test]
fn a_definition_changes_its_identity_with_what_its_nested_code_does() {
    // A loop's body, a `try`'s `catch`, an arm of a `match`, and a lambda's
    // body are bodies or nodes of their own inside the definition.
    let first = identity(NESTED, "h", 0);
    assert_eq!(identity(NESTED, "h", 4), first);
    for (from, to) in [
        ("x * 2", "x * 3"),
        ("catch 0", "catch 5"),
        ("0 => 1", "0 => 2"),
        ("a + picked", "a - picked"),
    ] {
        let changed = NESTED.replace(from, to);
        assert_ne!(identity(&changed, "h", 0), first, "{from} to {to}");
    }
}

#[test]
fn definitions_that_call_each_other_have_the_same_identities_whichever_is_found_first() {
    // Declared in one order and in the other, so that each is found first
    // in one of the two: `definitions` finds them in the order declared.
    let even = "fn even(n: Int): Bool { if n == 0 { true } else { odd(n - 1) } }";
    let odd = "fn odd(n: Int): Bool { if n == 0 { false } else { even(n - 1) } }";
    let found = [
        format!("{even}\n{odd}\n[even(10), odd(7)]"),
        format!("{odd}\n{even}\n[even(10), odd(7)]"),
    ]
    .map(|text| {
        let mut identities = CodeIdentities::new(program(&text, 0));
        ["even", "odd"].map(|name| definition(&mut identities, name))
    });
    assert_eq!(found[0], found[1]);
    assert_ne!(found[0][0], found[0][1]);
    // And a definition that calls itself.
    let fact = "fn fact(n: Int): Int { if n <= 1 { 1 } else { n * fact(n - 1) } }\nfact(5)";
    assert_eq!(identity(fact, "fact", 0), identity(fact, "fact", 2));
}
