//! Compare the static metadata a host reads with ordinary GCSL values.

use std::sync::Arc;

use gcsl2::{Bindings, Load, Loaded, MemoryHost, Options, Program, Sequential, Stop, View, Want};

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
    value.to_string()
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
