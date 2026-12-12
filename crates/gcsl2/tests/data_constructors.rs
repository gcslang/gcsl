//! Constructor calls made while reading a typed document.
use gcsl2::diagnostics::{Color, render};
use gcsl2::{
    Bindings, FromGcsl, Load, MemoryHost, Options, Program, Sequential, SourceMap, Stop, Want, run,
};
use std::path::Path;
use std::sync::Arc;

fn check(script: &str) {
    let text = format!("import \"json\"\nimport Data from \"data\"\n{script}\ntrue");
    let mut sources = SourceMap::new();
    let outcome = run(&mut sources, "document.gcsls", &text);
    assert!(
        outcome.diagnostics.is_empty() && outcome.value.is_some(),
        "{}",
        render(&outcome.diagnostics, &sources, Color::Never)
    );
}

#[test]
fn recursive_inputs_only_retry_after_the_data_or_type_arguments_change() {
    check(
        r####"
type N = distinct Int
fn N(x: N | Int): N { N{ (x: Int) + 1 } }
type Loop = distinct Int
fn Loop(x: Loop): Loop { x }
type Box<T> = distinct { value: T }
fn Box<T>(v: T): Box<T> { Box<T>{ value = v } }
type Row = { count: N?; next: Row? }
assert json.parse("1", into = N) == N{ 2 }
assert (try json.parse("1", into = Loop)) is Error::Mismatch
assert json.parse("4", into = Box<Box<Int>>).value.value == 4
let empty = json.parse(r"""{}""", into = Row)
assert empty.count == none and empty.next == none
let row = json.parse(r"""{"count":null,"next":{"count":5}}""", into = Row)
assert row == { count = none; next = { count = N{ 6 }; next = none } }
"####,
    );
}

#[test]
fn an_imported_library_constructor_needs_no_explicit_call() {
    check(
        r####"
import Path from "path"
let p = json.parse(r""" "a/b" """, into = Path)
assert (p: String) == "a/b"
"####,
    );
}

#[test]
fn nested_calls_use_their_own_input_types_and_keep_the_returned_marks() {
    check(
        r####"
type Name = sealed distinct String
fn Name(s: String): Name { Name{ s + "!" } }
type Box<T> = distinct { value: T }
fn Box<T>(v: T): Box<T> { Box<T>{ value = v } }
type Config = { names: List<Box<Name>>; jobs: Float }
let config = json.parse(r"""{"names":["a","b"],"jobs":3}""", into = Config)
assert config.names[0].value == Name{ "a!" }
assert config.names[1].value == Name{ "b!" }
assert config.jobs == 3.0
"####,
    );
}

#[test]
fn constructor_failure_names_the_place_and_preserves_the_thrown_value() {
    check(
        r####"
type Name = distinct String
fn Name(s: String): Name {
    if s == "" { throw Error::Message{ "empty name" } }
    Name{ s }
}
type Config = { names: List<Name> }
let error = try json.parse(r"""{"names":["ok",""]}""", into = Config)
assert error is Error::Mismatch
assert error.path == "$.names[1]"
assert error.expected == "Name"
assert error.found.contains("empty name")
"####,
    );
}

#[test]
fn a_rejected_union_member_does_not_run_its_constructor() {
    check(
        r####"
type Reject = distinct Int
fn Reject(_v: Int): Reject { abort "the losing branch ran" }
type Accept = distinct Int
fn Accept(v: Int): Accept { Accept{ v + 1 } }
type Row = { value: Reject; kind: "first" } | { value: Accept; kind: "second" }
let result = json.parse(r"""{"value":2,"kind":"second"}""", into = Row)
assert result.value == Accept{ 3 }
"####,
    );
}

#[test]
fn an_unavailable_constructor_cannot_be_bypassed_with_a_raw_payload() {
    check(
        r####"
type Two = distinct Int
fn Two(x: Int, y: Int): Two { Two{ x + y } }
type Ordered = distinct Int
fn Ordered(x: Int) -> Ordered { Ordered{ x + 1 } }
type Wrong = distinct Int
fn Wrong(x: Int): Int { x }
assert (try json.parse("1", into = Two)) is Error::Mismatch
assert (try json.parse("1", into = Ordered)) is Error::Mismatch
assert (try json.parse("1", into = Wrong)) is Error::Mismatch
"####,
    );
}

#[test]
fn constructors_keep_their_own_directory_and_definition_after_linking() {
    let module = |offset| {
        format!(
            r#"
offset = {offset}
type Count = sealed distinct Int
fn Count(n: Int): Count {{ Count{{ n + offset }} }}
"#
        )
    };
    let files = MemoryHost::new()
        .with_file("/project/mod.gcsl", "")
        .with_file("/project/left/mod.gcsl", module(1))
        .with_file("/project/right/mod.gcsl", module(10))
        .with_file(
            "/project/main.gcsl",
            r#"
import "json"
import left
import right
let l = json.parse("5", into = left.Count)
let r = json.parse("5", into = right.Count)
l + r
"#,
        );
    let loaded = Program::load_file(
        Load {
            files: Arc::new(files),
            options: Options::new(),
            module_name: None,
            jobs: &Sequential,
            bindings: Bindings::new(),
        },
        Path::new("/project/main.gcsl"),
    )
    .unwrap();
    assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
    let program = loaded.program.unwrap();
    let Stop::Finished(Ok(result)) = program.request(Want::Look(program.root())).run() else {
        panic!("both calls should complete")
    };
    assert_eq!(i64::from_gcsl(&result).unwrap(), 21);
}

#[test]
fn an_abort_in_a_constructor_remains_uncatchable() {
    let mut sources = SourceMap::new();
    let outcome = run(
        &mut sources,
        "abort.gcsls",
        r#"
import "json"
type Stop = distinct Int
fn Stop(_x: Int): Stop { abort "stop here" }
try json.parse("1", into = Stop)
"#,
    );
    let diagnostic = render(&outcome.diagnostics, &sources, Color::Never);
    assert!(
        outcome.value.is_none() && diagnostic.contains("stop here"),
        "{diagnostic}"
    );
}
