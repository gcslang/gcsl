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
