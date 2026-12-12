//! The path module is pure, even in a program with no host bindings.
use std::sync::Arc;

use gcsl2::diagnostics::{Color, render};
use gcsl2::{
    Bindings, FromGcsl, Load, MemoryHost, Options, Program, Sequential, Stop, Value, Want,
};

fn check(source: &str) {
    let loaded = Program::load_text(
        Load {
            files: Arc::new(MemoryHost::new()),
            options: Options::new(),
            module_name: None,
            jobs: &Sequential,
            bindings: Bindings::nothing(),
        },
        "paths.gcsls",
        &format!("import Path from \"path\"\n{source}\ntrue"),
    );
    assert!(
        loaded.diagnostics.is_empty(),
        "{}",
        render(&loaded.diagnostics, &loaded.sources, Color::Never)
    );
    let p = loaded.program.unwrap();
    let Stop::Finished(Ok(answer)) = p.request(Want::Complete(p.root())).run() else {
        panic!("path checks failed or tried to reach a host\n{source}")
    };
    assert!(matches!(Value::from_gcsl(&answer), Ok(Value::Bool(true))));
}

#[test]
fn joining_and_replacing_preserve_spelling() {
    check(
        r#"
        let out = Path("build") / "report.txt"
        assert out.name() == "report.txt"
        assert out.stem() == "report"
        assert out.extension() == "txt"
        assert out.parent() == Path("build")
        assert out.withName("alt") == Path("build/alt")
        assert out.withExtension("log") == Path("build/report.log")
        assert out.withExtension("") == Path("build/report")
        assert Path("/tmp/") / Path("α.β.γ") == Path("/tmp/α.β.γ")
        assert Path("/tmp/α.β.γ").stem() == "α.β"
        assert Path(".hidden").extension() == none
        assert Path("a").parent() == none
        assert Path("/").parent() == none
        assert Path("/x").parent() == Path("/")
        assert Path("./a") != Path("a")
        assert (try Path("here") / "/elsewhere") is Error::InvalidArgument
    "#,
    );
}

#[test]
fn normalizing_and_testing_components_do_not_touch_the_file_system() {
    check(
        r#"
        let file = Path("/foo//bar/baz/")
        assert file.parts() == ["/", "foo", "bar", "baz"]
        assert file.isAbsolute()
        assert file.startsWith("/foo/bar")
        assert not file.startsWith("/fo")
        assert not file.startsWith("foo")
        assert file.relativeTo(Path("/foo")) == Path("bar/baz")
        assert file.relativeTo(file) == Path(".")
        assert (try file.relativeTo("/foobar")) is Error::InvalidArgument
        assert Path("/../../x/./a/..").normalize() == Path("/x")
        assert Path("a/../../b//c/..").normalize() == Path("../b")
        assert Path("a/..").normalize() == Path(".")
        assert Path("/").normalize() == Path("/")
    "#,
    );
}

#[test]
fn ordinary_path_queries_do_not_add_spurious_errors() {
    check(
        r#"
        import "inspect"
        assert inspect.throws(Path.name) == Never
        assert inspect.throws(Path.parent) == Never
        assert inspect.throws(Path.normalize) == Never
    "#,
    );
}
