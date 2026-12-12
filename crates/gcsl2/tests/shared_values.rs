//! Completing a shared container can skip only successful traversals.

use std::sync::Arc;

use gcsl2::{
    Bindings, Int, Load, MemoryHost, Options, Program, Sequential, Stop, Value, View, Want,
};

fn program(text: &str, bindings: Bindings) -> Program {
    let loaded = Program::load_text(
        Load {
            files: Arc::new(MemoryHost::new()),
            options: Options::new(),
            module_name: Some("test"),
            jobs: &Sequential,
            bindings,
        },
        "input.gcsls",
        text,
    );
    assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
    loaded.program.expect("a program")
}

#[test]
fn completing_the_same_container_still_reports_a_failed_part() {
    let program = program("let x = { list = [[1 // 0]] }\n[x, x]", Bindings::nothing());
    let Stop::Finished(Ok(root)) = program.request(Want::Look(program.root())).run() else {
        panic!("looking at the list should finish")
    };
    let Some(View::List(items)) = root.view() else {
        panic!("expected a list")
    };
    for target in [root.clone(), items[0].clone(), items[1].clone(), root] {
        let Stop::Finished(Err(failure)) = program.request(Want::Complete(target)).run() else {
            panic!("the nested division must still fail")
        };
        assert!(failure.diagnostic.message.contains("zero"));
    }
}

#[test]
fn abandoning_a_request_does_not_complete_a_shared_container() {
    let mut bindings = Bindings::new();
    bindings.defer_all();
    let program = program(
        "extern fn read(): Int\nlet x = { list = [[read()]] }\n[x, x]",
        bindings,
    );
    let complete = || program.request(Want::Complete(program.root()));
    let Stop::Waiting(first) = complete().run() else {
        panic!("the nested operation should block")
    };
    let mut again = complete();
    let Stop::Waiting(next) = again.run() else {
        panic!("the second request needs the same operation")
    };
    assert_eq!(first.len(), 1);
    assert_eq!(next.len(), 1);
    assert_eq!(next[0].call, first[0].call);
    first[0]
        .take_fulfil()
        .unwrap()
        .value(Value::Int(Int::from(7)));
    for result in [again.run(), complete().run()] {
        let Stop::Finished(Ok(handle)) = result else {
            panic!("all parts should now be available")
        };
        let value = <Value as gcsl2::FromGcsl>::from_gcsl(&handle).unwrap();
        assert_eq!(value.to_string(), "[{ list = [[7]] }, { list = [[7]] }]");
    }
}
