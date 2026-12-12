//! User debug methods in a value with sharing or pending work.

use std::sync::Arc;

use gcsl2::{
    Bindings, FromGcsl, Load, MemoryHost, Options, Program, Sequential, Stop, Value, View, Want,
};

fn load(source: &str) -> Program {
    let mut bindings = Bindings::nothing();
    bindings.defer_all();
    let loaded = Program::load_text(
        Load {
            files: Arc::new(MemoryHost::new()),
            options: Options::new(),
            jobs: &Sequential,
            module_name: Some("test"),
            bindings,
        },
        "debug.gcsls",
        source,
    );
    loaded
        .program
        .unwrap_or_else(|| panic!("{:?}", loaded.diagnostics))
}

const DEBUG: &str = r#"
extern fn format(n: Int): String
type Version = distinct Int
impl Debug for Version { fn debugString(): String { format((this: Int)) } }
let common = { item = Version{ 1 } }
let data = [common, common, { item = Version{ 2 } }]
"#;

#[test]
fn a_debug_method_runs_once_per_shared_value_and_survives_waiting() {
    let app = load(&format!("{DEBUG}data.debugString()"));
    let mut request = app.request(Want::Complete(app.root()));
    for n in [2, 1] {
        let Stop::Waiting(demands) = request.run() else {
            panic!("expected format({n})")
        };
        let [demand] = &*demands else {
            panic!("one pending method")
        };
        let call = demand.deferred_call().unwrap();
        let Stop::Finished(Ok(value)) = app.request(Want::Complete(call.args()[0].clone())).run()
        else {
            panic!("expected an integer")
        };
        assert_eq!(i64::from_gcsl(&value).unwrap(), n);
        demand
            .take_fulfil()
            .unwrap()
            .value(Value::String(format!("v{n}").into()));
    }
    let Stop::Finished(Ok(handle)) = request.run() else {
        panic!("expected a debug string")
    };
    let Some(View::String(text)) = handle.view() else {
        panic!("expected text")
    };
    assert_eq!(&*text, "[{ item = v1 }, { item = v1 }, { item = v2 }]");
}

#[test]
fn a_host_can_compute_the_value_without_calling_its_debug_methods() {
    let app = load(&format!("{DEBUG}data"));
    let Stop::Finished(Ok(handle)) = app.request(Want::Complete(app.root())).run() else {
        panic!("the file needs no host operation")
    };
    assert!(matches!(handle.view(), Some(View::List(_))));
}
