//! Compare the static metadata a host reads with ordinary GCSL values.

use std::fmt::Write;
use std::path::Path;
use std::sync::Arc;

use gcsl2::{
    Bindings, Load, Loaded, MemoryHost, Options, Program, RtType, Sequential, Session, Stop, Value,
    View, Want,
};

fn load(text: &str) -> Loaded {
    Program::load_text(
        Load {
            files: Arc::new(MemoryHost::new()),
            options: Options::new(),
            module_name: None,
            jobs: &Sequential,
            bindings: Bindings::nothing(),
        },
        "input.gcsls",
        text,
    )
}

fn metadata(text: &str) -> String {
    loaded_metadata(load(text))
}

fn loaded_metadata(loaded: Loaded) -> String {
    property_value(loaded).to_string()
}

fn property_value(loaded: Loaded) -> Value {
    assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
    let program = loaded.program.expect("checked");
    let Stop::Finished(Ok(handle)) = program.request(Want::Look(program.root())).run() else {
        panic!("looking at the definition should finish")
    };
    let Some(View::Callable(callable)) = handle.view() else {
        panic!("expected a callable")
    };
    let definition = callable.definition().expect("a named definition");
    let [(_, value)] = definition.properties() else {
        panic!("expected one property")
    };
    value.clone()
}

fn rejected(text: &str, message: &str) {
    let loaded = load(text);
    assert!(loaded.program.is_none(), "{text}");
    assert!(
        loaded
            .diagnostics
            .iter()
            .any(|d| d.message.contains(message)),
        "{:?}",
        loaded.diagnostics
    );
}

#[test]
fn property_parameters_name_the_fields_of_the_result() {
    for pattern in [
        "{}: {}",
        "[]: List<Int>",
        "{ x }: { x: Int }",
        "[x]: List<Int>",
    ] {
        rejected(
            &format!("property p({pattern})\n1"),
            "a property's parameter needs a name",
        );
    }
    rejected("property p(x: Int, x: Int)\n1", "declared twice");
}

#[test]
fn a_property_cannot_wrap_a_constant_in_a_callable() {
    rejected(
        "property p(body: Thunk<Int>)\n#[p(1)] fn f(): Int { 1 }\nf",
        "a property's argument must be a constant",
    );
}

#[test]
fn an_earlier_parameter_hides_an_outer_constant_in_a_default() {
    rejected(
        "let x = 99\nproperty p(x: Int, y: Int = x)\n#[p(1)] fn f(): Int { x }\nf",
        "a property's default must be a constant",
    );
}

#[test]
fn an_object_reads_its_own_earlier_fields() {
    assert_eq!(
        metadata(
            "property timing(window: { start: Float; end: Float })\nlet start = 99\n#[timing({ start = 2; end = start })] fn deploy(): Int { start }\ndeploy"
        ),
        "{ window = { start = 2.0; end = 2.0 } }"
    );
    assert_eq!(
        metadata(
            "type MyNum = distinct Float\nproperty p(x: Any)\n#[p({ a = 3; b = MyNum{ a } })] fn f(): Int { 1 }\nf"
        ),
        "{ x = { a = 3; b = MyNum{ 3.0 } } }"
    );
    assert_eq!(
        metadata("property p(x: { a: Int; b: Int })\n#[p({ a = 1; b = a })] fn f(): Int { 1 }\nf"),
        "{ x = { a = 1; b = 1 } }"
    );
    assert_eq!(
        metadata(
            "property p(x: { a: {ok: Int}; b: {ok: Int} })\nlet a = { bad = 99 }\n#[p({ a = {ok = 1}; b = a })] fn f(): Int { a.bad }\nf"
        ),
        "{ x = { a = { ok = 1 }; b = { ok = 1 } } }"
    );
}

#[test]
fn declaring_a_constant_converts_its_value_before_a_property_receives_it() {
    assert_eq!(
        metadata("let x: Float = 3\nproperty p(x: Any)\n#[p(x)] fn f(): Int { 1 }\nf"),
        "{ x = 3.0 }"
    );
    assert_eq!(
        metadata(
            "property p(x: Any)\nfn outer() { let n: Float = 12; #[p(n)] fn f(): Int { 1 }; f }\nouter()"
        ),
        "{ x = 12.0 }"
    );
    assert_eq!(
        metadata(
            "type MyNum = distinct Float\nproperty p(x: Any)\n#[p(MyNum{ 3 })] fn f(): Int { 1 }\nf"
        ),
        "{ x = MyNum{ 3.0 } }"
    );
}

#[test]
fn rest_parameters_convert_each_item() {
    assert_eq!(
        metadata("property p(...xs: Float)\n#[p(1, 2)] fn f(): Int { 1 }\nf"),
        "{ xs = [1.0, 2.0] }"
    );
    for usage in ["#[p()]", "#[p]"] {
        assert_eq!(
            metadata(&format!(
                "property p(...xs: Thunk<Int>)\n{usage} fn f(): Int {{ 1 }}\nf"
            )),
            "{ xs = [] }"
        );
    }
}

#[test]
fn a_property_preserves_member_marks_and_converts_union_payloads() {
    assert_eq!(
        metadata(
            "type AB = { a: Int } | { b: Float }\nproperty p(x: AB | { c: Int })\n#[p({ b = 3 })] fn f(): Int { 1 }\nf"
        ),
        "{ x = { b = 3.0 } }"
    );
    assert_eq!(
        metadata(
            "type B = distinct { b: Int }\nproperty p(x: { a: Int } | B)\n#[p(B{ b = 3 })] fn f(): Int { 1 }\nf"
        ),
        "{ x = B{ b = 3 } }"
    );
}

#[test]
fn property_lowering_handles_long_chains_of_annotated_constants() {
    let mut source = String::from("property p(x: Any)\nlet n0: Any = 1\n");
    for i in 0..2000 {
        writeln!(source, "let n{}: Any = [n{i}]", i + 1).unwrap();
    }
    source.push_str("#[p(n2000)] fn f(): Int { 1 }\nf");
    let Value::Object(fields) = property_value(load(&source)) else {
        panic!("expected a record")
    };
    let mut item = fields.get("x").unwrap();
    for _ in 0..2000 {
        let Value::List(list) = item else {
            panic!("expected a list")
        };
        item = list.get(0).unwrap();
    }
    assert_eq!(item.to_string(), "1");
}

#[test]
fn types_inside_metadata_use_the_linked_programs_table() {
    let loaded = load(
        "type First = distinct String\ntype Second = distinct Float\nproperty p(types: List<Type<Any>> = [Second, First])\n#[p] fn f(): Int { 1 }\n[First, Second, f]",
    );
    assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
    let program = loaded.program.expect("checked");
    let Stop::Finished(Ok(handle)) = program.request(Want::Complete(program.root())).run() else {
        panic!("looking at the definition should finish")
    };
    let Some(View::List(items)) = handle.view() else {
        panic!("expected a list")
    };
    let Some(View::Callable(callable)) = items[2].view() else {
        panic!("expected a callable")
    };
    let definition = callable.definition().expect("a named definition");
    let [(_, Value::Object(fields))] = definition.properties() else {
        panic!("expected one property")
    };
    let Some(Value::List(types)) = fields.get("types") else {
        panic!("expected a list")
    };
    for (index, handle) in items[..2].iter().rev().enumerate() {
        let Some(View::Type(expected)) = handle.view() else {
            panic!("expected a type")
        };
        let Some(Value::Type(actual)) = types.get(index) else {
            panic!("expected a type")
        };
        let (RtType::Named(expected), RtType::Named(actual)) = (&*expected, &*actual) else {
            panic!("expected declared types")
        };
        assert_eq!(actual.name, expected.name);
        assert_eq!(actual.def, expected.def);
    }
}

#[test]
fn an_edit_can_introduce_the_first_property_in_a_different_directory() {
    let files = MemoryHost::new()
        .with_file("/proj/mod.gcsl", "")
        .with_file("/proj/lib/lib.gcsl", "limit = { seconds = 30 }")
        .with_file("/proj/main.gcsl", "import limit from lib\nlimit");
    let mut session = Session::new(Arc::new(files), &Options::new());
    let main = Path::new("/proj/main.gcsl");
    let extra = Path::new("/proj/extra.gcsl");
    let check = |session: &mut Session| {
        let checked = session.check_module(&Sequential, main).unwrap();
        assert!(checked.diagnostics.is_empty(), "{:?}", checked.diagnostics);
        let analyzed = session.analyze_module(&Sequential, main).unwrap();
        assert!(
            analyzed.diagnostics.is_empty(),
            "{:?}",
            analyzed.diagnostics
        );
    };
    check(&mut session);
    let code =
        "import limit from lib\nproperty p(x: { seconds: Int })\n#[p(limit)] fn f(): Int { 1 }";
    for path in [main, extra] {
        session.set_text(path, code);
        check(&mut session);
        session.clear_text(path);
        check(&mut session);
    }
}

#[test]
fn an_object_can_hide_an_import_but_field_reads_are_not_constants() {
    let files = MemoryHost::new()
        .with_file("/proj/mod.gcsl", "")
        .with_file("/proj/lib/lib.gcsl", "limit = 7")
        .with_file(
            "/proj/main.gcsl",
            "import lib\nproperty p(x: Any)\n#[p({ lib = { limit = 11 }; y = lib.limit })] fn f(): Int { lib.limit }\nf",
        );
    let loaded = Program::load_file(
        Load {
            files: Arc::new(files),
            options: Options::new(),
            module_name: None,
            jobs: &Sequential,
            bindings: Bindings::nothing(),
        },
        "/proj/main.gcsl".as_ref(),
    )
    .unwrap();
    assert!(loaded.program.is_none());
    assert!(
        loaded
            .diagnostics
            .iter()
            .any(|d| d.message.contains("not a field read")),
        "{:?}",
        loaded.diagnostics
    );
}

#[test]
fn a_property_can_read_an_imported_constant_or_a_default_from_another_file() {
    for source in [
        "import p, limit from lib\n#[p(limit)]",
        "import lib\n#[lib.p(lib.limit)]",
        "import lib\n#[lib.p]",
    ] {
        let files = MemoryHost::new()
            .with_file("/proj/mod.gcsl", "")
            .with_file(
                "/proj/lib/lib.gcsl",
                "type Port = distinct Int\nlimit: Float = 7\nproperty p(n: Any = limit, types: List<Type<Any>> = [Port])"
            )
            .with_file("/proj/main.gcsl", format!("{source} fn f(): Int {{ 1 }}\nf"));
        let program = Program::load_file(
            Load {
                files: Arc::new(files),
                options: Options::new(),
                module_name: None,
                jobs: &Sequential,
                bindings: Bindings::nothing(),
            },
            "/proj/main.gcsl".as_ref(),
        )
        .unwrap();
        assert_eq!(loaded_metadata(program), "{ n = 7.0; types = [Port] }");
    }
}
