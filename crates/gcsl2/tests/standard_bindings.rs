//! Standard operations belong to actual bundled modules or a checked
//! replacement. Internal wrappers must not grant ambient access.
use std::sync::Arc;

use gcsl2::diagnostics::{Color, render};
use gcsl2::{Bindings, Load, Loaded, MemoryHost, Options, Program, Sequential, Stop, Want};

fn load(host: MemoryHost, bindings: Bindings, source: &str) -> Loaded {
    Program::load_text(
        Load {
            files: Arc::new(host),
            options: Options::new(),
            module_name: None,
            jobs: &Sequential,
            bindings,
        },
        "test.gcsls",
        source,
    )
}

fn check(host: MemoryHost, bindings: Bindings, source: &str) {
    let loaded = load(host, bindings, source);
    assert!(
        loaded.diagnostics.is_empty(),
        "{}",
        render(&loaded.diagnostics, &loaded.sources, Color::Never)
    );
    let p = loaded.program.unwrap();
    match p.request(Want::Complete(p.root())).run() {
        Stop::Finished(Ok(_)) => {}
        Stop::Finished(Err(f)) => panic!(
            "{}",
            render(
                std::slice::from_ref(&f.diagnostic),
                &loaded.sources,
                Color::Never
            )
        ),
        Stop::Waiting(_) => panic!("unexpected unbound call"),
    }
}

fn replacement(module: &str, text: String) -> MemoryHost {
    MemoryHost::new()
        .with_file("/custom/mod.gcsl", text)
        .with_standard_replacement(module, "/custom")
}

#[test]
fn replacing_a_pure_dependency_changes_what_fs_sees() {
    let path = include_str!("../src/standard/path.gcsl").replace(
        "fn name(): String {",
        "fn name(): String { if (this: String) == \"actual\" { return \"virtual\" }\n",
    );
    check(
        replacement("path", path),
        Bindings::nothing(),
        r#"
        import File from "fs"
        assert File("actual").name() == "virtual"
        true
    "#,
    )
}

#[test]
fn a_replacement_can_implement_an_extern_in_the_language() {
    let env = include_str!("../src/standard/env.gcsl").replace(
        "extern fn args(): List<String>",
        "fn args(): List<String> { [\"replacement\"] }",
    );
    check(
        replacement("env", env),
        Bindings::system(vec!["host".into()]),
        r#"
        import "env"
        assert env.args() == ["replacement"]
        assert env.platform().os != ""
        true
    "#,
    )
}

#[test]
fn replacing_fs_preserves_imported_handle_types_and_other_host_operations() {
    let fs = include_str!("../src/standard/fs.gcsl")
        .replace("extern fn exists() -> Bool", "fn exists() -> Bool { true }");
    check(
        replacement("fs", fs),
        Bindings::system(Vec::new()),
        r#"
        import "fs"
        import "io"
        assert fs.File("never-created").exists()
        assert fs.Dir.current().file("never-created").exists()
        assert io.stdout != io.stderr
        true
    "#,
    )
}

#[test]
fn the_contract_checks_methods_even_when_not_used() {
    let fs = include_str!("../src/standard/fs.gcsl")
        .replace("extern fn size() -> Int", "extern fn size() -> Bool");
    let result = load(
        replacement("fs", fs),
        Bindings::nothing(),
        "import \"fs\"\ntrue",
    );
    assert!(result.program.is_none());
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.message.contains("replacement") && d.message.contains("File.size")),
        "{}",
        render(&result.diagnostics, &result.sources, Color::Never)
    );
}

#[test]
fn explicit_overrides_win_and_unused_user_bindings_are_still_checked() {
    let mut bindings = Bindings::system(vec!["host".into()]);
    bindings.function("env:args", || vec![String::from("override")]);
    check(
        MemoryHost::new(),
        bindings,
        "import \"env\"\nassert env.args() == [\"override\"]\ntrue",
    );
    let mut bindings = Bindings::system(Vec::new());
    bindings.function("env:args", Vec::<String>::new);
    let result = load(MemoryHost::new(), bindings, "true");
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.message.contains("names no declaration"))
    );
}

#[test]
fn naming_a_user_module_after_a_standard_one_does_not_grant_its_bindings() {
    let loaded = Program::load_text(
        Load {
            files: Arc::new(MemoryHost::new()),
            options: Options::new(),
            module_name: Some("env"),
            jobs: &Sequential,
            bindings: Bindings::system(vec!["host".into()]),
        },
        "test.gcsls",
        "extern fn args(): List<String>\nargs()",
    );
    assert!(loaded.program.is_none());
    assert!(
        loaded
            .diagnostics
            .iter()
            .any(|d| d.message.contains("no host performs `env:args`")),
        "{:?}",
        loaded.diagnostics
    );
}

#[test]
fn missing_direct_uses_are_diagnosed_before_running() {
    let result = load(
        MemoryHost::new(),
        Bindings::standard(),
        "import File from \"fs\"\nfn hidden() -> Bool { File(\"name\").exists() }\ntrue",
    );
    assert!(result.program.is_none());
    assert!(result.diagnostics.iter().any(|d| d.message.contains("no host performs") && d.message.contains("fs:File.exists")));
}
