//! The inspect module reads metadata without invoking the inspected code.

use std::sync::Arc;

use gcsl2::diagnostics::{Color, render};
use gcsl2::{
    Bindings, FromGcsl, Load, MemoryHost, Options, Program, Sequential, Stop, Value, View, Want,
};

fn program(text: &str) -> Program {
    let loaded = Program::load_text(
        Load {
            files: Arc::new(MemoryHost::new()),
            options: Options::new(),
            module_name: Some("sample"),
            jobs: &Sequential,
            bindings: Bindings::nothing(),
        },
        "input.gcsls",
        &format!("import \"inspect\"\n{text}"),
    );
    assert!(
        loaded.diagnostics.is_empty(),
        "{}",
        render(&loaded.diagnostics, &loaded.sources, Color::Never)
    );
    loaded.program.expect("checked")
}

fn value(text: &str) -> String {
    let program = program(text);
    let Stop::Finished(Ok(handle)) = program.request(Want::Complete(program.root())).run() else {
        panic!("inspection needs no host")
    };
    Value::from_gcsl(&handle).unwrap().to_string()
}

#[test]
fn identity_reads_the_same_recipe_as_a_host_without_forcing_it() {
    let program = program(
        "extern fn read(): Int\nlet x = read()\n[x, inspect.identity(x), inspect.identity(1 // 0)]",
    );
    let Stop::Finished(Ok(root)) = program.request(Want::Look(program.root())).run() else {
        panic!("the list is lazy")
    };
    let Some(View::List(items)) = root.view() else {
        panic!("expected a list")
    };
    let expected = items[0]
        .identity()
        .as_bytes()
        .iter()
        .fold(String::new(), |mut text, byte| {
            use std::fmt::Write;
            write!(text, "{byte:02x}").unwrap();
            text
        });
    for (index, item) in items[1..].iter().enumerate() {
        let Stop::Finished(Ok(result)) = program.request(Want::Complete(item.clone())).run() else {
            panic!("identity evaluated its argument")
        };
        let hash = String::from_gcsl(&result).unwrap();
        assert_eq!(hash.len(), expected.len());
        assert_eq!(hash == expected, index == 0);
    }
    assert!(items[0].view().is_none());
}

#[test]
fn the_language_and_host_agree_on_purity_and_order_is_independent() {
    let text = r#"extern fn read(): Int
fn pure(): Int { 2 }
fn ordered() -> Int { 3 }
fn lazy(): String { inspect.identity(read()) }
let functions: List<Callable> = [pure, ordered, read, lazy, () => read()]
[functions, functions.map(inspect.isPure), functions.map(inspect.isOrdered)]"#;
    let program = program(text);
    let Stop::Finished(Ok(root)) = program.request(Want::Complete(program.root())).run() else {
        panic!("metadata invoked a callable")
    };
    let Some(View::List(items)) = root.view() else {
        panic!()
    };
    let Some(View::List(functions)) = items[0].view() else {
        panic!()
    };
    let flags = functions
        .iter()
        .map(|item| {
            let Some(View::Callable(f)) = item.view() else {
                panic!()
            };
            f.is_pure().unwrap()
        })
        .collect::<Vec<_>>();
    assert_eq!(flags, [true, true, false, true, false]);
    assert_eq!(
        Value::from_gcsl(&items[1]).unwrap().to_string(),
        format!("{flags:?}")
    );
    assert_eq!(
        Value::from_gcsl(&items[2]).unwrap().to_string(),
        "[false, true, false, false, false]"
    );
}

#[test]
fn property_reads_a_typed_record_on_an_entry_and_its_thunk() {
    let text = r#"property timeout(seconds: Int = 4)
property repeated tag(value: String)
defkind test(_name: String, body: Thunk<Int>): Int {
    inspect.property(body, timeout)?.seconds ?? 0
}
#[timeout] #[tag("vm")] #[tag("slow")] test boots() { 1 // 0 }
fn absent(): Int { 3 }
[inspect.property(test@boots, timeout)?.seconds, test@boots(),
 inspect.property(test@boots, tag).map(t => t.value),
 inspect.property(absent, timeout), inspect.property(() => 2, tag)]"#;
    assert_eq!(value(text), r#"[4, 4, ["vm", "slow"], none, []]"#);
}

#[test]
fn a_shadowed_property_does_not_read_an_unrelated_record_of_the_same_name() {
    let text = r#"property tag(n: Int)
#[tag(7)] fn f(): Int { 1 }
fn local() {
    property tag(label: String)
    inspect.property(f, tag)
}
[inspect.property(f, tag), local()]"#;
    assert_eq!(value(text), "[{ n = 7 }, none]");
}

#[test]
fn definition_points_at_the_written_name_for_an_entry_and_its_thunk() {
    let text = r#"defkind test(_name: String, body: Thunk<Int>) {
    inspect.definition(body)
}
test boots() { 1 // 0 }
fn work(): Int { 3 }
let f = inspect.definition(work)
let g = test@boots()
[f?.kind, f?.name, f?.file, f?.line, g?.kind, g?.name, g?.line,
 inspect.identical(g, inspect.definition(test@boots)), inspect.definition(() => 2)]"#;
    assert_eq!(
        value(text),
        r#"["fn", "work", "input.gcsls", 6, "test", "boots", 5, true, none]"#
    );
}

#[test]
fn parameters_keep_declared_types_and_defaults() {
    let text = r#"type ID = distinct Int
fn work(value: ID, _label: String = "unknown"): ID { value }
let p = inspect.parameters(work)
[p.map(x => x.name), p.map(x => x.hasDefault),
 p[0].`type` == ID, p[1].`type` == String, inspect.parameters(() => 2)]"#;
    assert_eq!(
        value(text),
        r#"[["value", "_label"], [false, true], true, true, []]"#
    );
}

#[test]
fn generic_parameters_describe_their_bounds_and_undecided_lambdas() {
    let text = r#"fn first<T: Int>(items: List<T>): T { items[0] }
let id = x => x
let p = inspect.parameters(id)
[inspect.parameters(first<Int>)[0].`type` == List<Int>, p[0].name, p[0].`type` == Any]"#;
    assert_eq!(value(text), r#"[true, "x", true]"#);
}

#[test]
fn separately_checked_definitions_keep_their_own_files_and_type_numbers() {
    let files = MemoryHost::new()
        .with_file("/proj/mod.gcsl", "")
        .with_file(
            "/proj/lib/part.gcsl",
            "type ID = distinct String\nfn id(x: ID): ID { x }",
        )
        .with_file(
            "/proj/main.gcsl",
            r#"import "inspect"
import id, ID from lib
type Other = distinct String
let p = inspect.parameters(id)[0]
let place = inspect.definition(id)
[place?.directory, place?.file, place?.line, p.`type` == ID, p.`type` == Other]"#,
        );
    let mut sources = gcsl2::SourceMap::new();
    let result = gcsl2::run_file(
        &mut sources,
        Arc::new(files),
        &Options::new(),
        "/proj/main.gcsl".as_ref(),
    )
    .unwrap();
    assert!(
        result.diagnostics.is_empty(),
        "{}",
        render(&result.diagnostics, &sources, Color::Never)
    );
    assert_eq!(
        result.value.unwrap().to_string(),
        r#"["/proj/lib", "/proj/lib/part.gcsl", 2, true, false]"#
    );
}

#[test]
fn thunks_with_different_unused_arguments_have_different_identities() {
    let text = r#"defkind test(_name: String, body: Thunk<Int>) { body }
test boots(_x: Int) { 1 }
let a = test@boots(10)
let b = test@boots(11)
[inspect.identical(a, b), inspect.args(a)["_x"], inspect.args(b)["_x"]]"#;
    assert_eq!(value(text), "[false, 10, 11]");
}

#[test]
fn unused_named_arguments_are_fixed_and_stay_lazy() {
    let text = r#"extern fn read(): Int
defkind test(_name: String, body: Thunk<Int>) {
    inspect.args(body)
}
test boots(_n: Int, _later: Int, _label: String = "first") { 4 }
let fixed = test@boots(12, read())
[fixed["_n"], fixed["_label"], inspect.args(() => 1)]"#;
    assert_eq!(value(text), r#"[12, "first", {}]"#);
}

#[test]
fn throws_keeps_known_errors_and_widens_callback_errors() {
    let text = r#"fn ok(): Int { 1 }
fn call(f: (): Int): Int { f() }
type Error::Oops = {}
fn bad(): Int { throw Error::Oops{} }
[inspect.throws(ok) == Never, inspect.throws(call) == Error, inspect.throws(bad) == Error::Oops]"#;
    assert_eq!(value(text), "[true, true, true]");
}

#[test]
fn raw_and_identical_ignore_overridden_display_and_equality() {
    let text = r#"type Version = distinct String
impl Equatable for Version { fn equalBy(): Any { (this: String).replace(".0", "") } }
impl Debug for Version { fn debugString(): String { "custom" } }
let a = Version{ "1.0" }
let b = Version{ "1" }
[a == b, inspect.identical(a, b), inspect.raw(a) == "custom",
 inspect.identical([a], [Version{ "1.0" }]), inspect.identical(b, "1"),
 inspect.identical({ x = 1 + 2 }, { x = 3 })]"#;
    assert_eq!(value(text), "[true, false, false, true, false, true]");
}
