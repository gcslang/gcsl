//! Completion and host validation of shared containers.

use std::fmt::Write;
use std::sync::Arc;

use gcsl2::{
    Bindings, FromGcsl, Int, Key, Load, MakeError, MemoryHost, Options, Program, Sequential, Stop,
    Value, View, Want,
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
fn equality_waits_for_a_shared_field_and_still_checks_the_last_pair() {
    let mut text = String::from("extern fn read(): Int\nlet v0 = { a = read(); b = 1 }\n");
    for i in 0..48 {
        writeln!(text, "let v{} = {{ left = v{i}; right = v{i} }}", i + 1).unwrap();
    }
    text.push_str("[v48 == v48, [v48, v0] != [v48, { a = 9; b = 2 }]]");
    let mut bindings = Bindings::new();
    bindings.defer_all();
    let program = program(&text, bindings);
    let mut request = program.request(Want::Complete(program.root()));
    let Stop::Waiting(calls) = request.run() else {
        panic!("the first field must be read")
    };
    assert_eq!(calls.len(), 1);
    calls[0]
        .take_fulfil()
        .unwrap()
        .value(Value::Int(Int::from(9)));
    let Stop::Finished(Ok(root)) = request.run() else {
        panic!("one answer should suffice")
    };
    assert_eq!(Value::from_gcsl(&root).unwrap().to_string(), "[true, true]");
}

#[test]
fn equality_cannot_skip_a_failing_field_or_read_past_a_mismatch() {
    let text = "let x = { first = 1; bad = 1 // 0 }\n";
    assert!(matches!(
        raw(&format!("{text}x == {{ bad = 1 // 0; first = 2 }}")),
        Value::Bool(false)
    ));
    let program = program(&format!("{text}x == x"), Bindings::nothing());
    let Stop::Finished(Err(failure)) = program.request(Want::Complete(program.root())).run() else {
        panic!("a pair of references to x must still read bad")
    };
    assert!(failure.diagnostic.message.contains("zero"));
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

fn failing_argument_program(body: &str, deferred: bool) -> Program {
    let mut bindings = Bindings::new();
    bindings.function(
        "test:consume",
        |_: &gcsl2::OperationCall<'_>, _: Vec<i64>| -> i64 {
            panic!("a failed argument prevents the call")
        },
    );
    if deferred {
        bindings.defer_all();
    } else {
        bindings.function("test:read", |_: &gcsl2::OperationCall<'_>| 1_i64);
    }
    program(
        &format!(
            "extern fn read(): Int throws Error::Message\nextern fn consume(xs: List<Int>): Int throws Error::Message\n{body}"
        ),
        bindings,
    )
}

#[test]
fn waiting_for_one_argument_keeps_the_other_arguments_original_catcher() {
    // Preparing the list for `consume` can start a second strand to
    // evaluate the next item while the first waits. A failure of `bad`
    // must escape the inner try, even if the strand cached it on an
    // expression that was made inside that try.
    let before = gcsl2_runtime::count::live();
    let mut origin = None;
    for deferred in [false, true] {
        for (body, expected) in [
            (
                "let bad = 1 // 0\ntry consume([read(), bad + 1]) catch 0",
                None,
            ),
            (
                "try { let bad = 1 // 0; try consume([read(), bad + 1]) catch 0 } catch 4",
                Some(4),
            ),
            (
                "try { let bad = 1 // 0; consume([read(), bad + 1]) } catch 5",
                Some(5),
            ),
        ] {
            let program = failing_argument_program(body, deferred);
            let request = || program.request(Want::Complete(program.root()));
            let mut first = request();
            if deferred {
                let Stop::Waiting(demands) = first.run() else {
                    panic!("the first item waits")
                };
                assert_eq!(demands.len(), 1);
                demands[0]
                    .take_fulfil()
                    .unwrap()
                    .value(Value::Int(1.into()));
            }
            for result in [first.run(), request().run()] {
                let Stop::Finished(result) = result else {
                    panic!("one answer suffices")
                };
                if let Some(number) = expected {
                    assert_eq!(
                        Value::from_gcsl(&result.unwrap()).unwrap().to_string(),
                        number.to_string(),
                        "{body}"
                    );
                } else {
                    let failure = result.expect_err("an outside failure must propagate");
                    assert!(failure.diagnostic.message.contains("division by zero"));
                    let seen = (
                        failure.error.unwrap().identity(),
                        failure.diagnostic.primary.span,
                    );
                    assert_eq!(&seen, origin.get_or_insert(seen.clone()));
                }
            }
        }
    }
    assert_eq!(gcsl2_runtime::count::live(), before);
}

#[test]
fn separate_reads_of_a_failed_rest_share_its_error_after_a_wait() {
    let program = failing_argument_program(
        r#"fn check(n: Int): Bool { if n == 3 { throw "three" }; n > 1 }
let ys = [1, 2, 3, 4].filter(check)
[try consume([read(), ys.len()]) catch 0, try ys[1] catch 7]"#,
        true,
    );
    let Stop::Finished(Ok(root)) = program.request(Want::Look(program.root())).run() else {
        panic!("a list with a known length")
    };
    let Some(View::List(reads)) = root.view() else {
        panic!("two reads")
    };
    let read = |index: usize| program.request(Want::Complete(reads[index].clone())).run();
    let Stop::Waiting(demands) = read(0) else {
        panic!("the first argument waits")
    };
    assert_eq!(demands.len(), 1);
    demands[0]
        .take_fulfil()
        .unwrap()
        .value(Value::Int(1.into()));
    let mut origin = None;
    // Resume the abandoned request after a different path asks for the
    // same failing part. Each read can contribute its own outer trace.
    for index in [1, 0, 0, 1] {
        let Stop::Finished(Err(failure)) = read(index) else {
            panic!("the failure escaped both tries")
        };
        assert_eq!(failure.diagnostic.message, "three");
        let seen = (
            failure.error.unwrap().identity(),
            failure.diagnostic.primary.span,
        );
        assert_eq!(&seen, origin.get_or_insert(seen.clone()));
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
        let value = Value::from_gcsl(&handle).unwrap();
        assert_eq!(value.to_string(), "[{ list = [[7]] }, { list = [[7]] }]");
    }
}

#[test]
fn a_paused_list_rest_resumes_once_and_keeps_its_identity() {
    for (expression, expected) in [
        ("source", "[1, 2, 4]"),
        ("source.len()", "3"),
        ("source[-2..]", "[2, 4]"),
        ("source.map(x => x + 10)", "[11, 12, 14]"),
        ("source.skip(2).take(1)", "[4]"),
        ("source.chunk(2)", "[[1, 2], [4]]"),
        ("source.windows(2)", "[[1, 2], [2, 4]]"),
        ("source + [8]", "[1, 2, 4, 8]"),
        ("(source: List<Float>)", "[1.0, 2.0, 4.0]"),
    ] {
        paused_list(
            &format!(
                "let source = [1, 2, 3, 4].filter(x => x != 3 or accept())\nlet xs = {expression}"
            ),
            expected,
        );
    }
    // Stop on the first item after a wide window, while the next one
    // has already reused the overlap with its predecessor.
    paused_list(
        "let xs = (0..37).filter(i => i != 34 or accept()).windows(34).map(w => [w[0], w[-1]])",
        "[[0, 33], [1, 35], [2, 36]]",
    );
    paused_list(
        "type Count = distinct Int
impl Iterator<Int> for Count {
    fn next(): [Int, Iterator<Int>]? {
        let n = (this: Int)
        if n == 3 and not accept() { none }
        else { [n, Count{ n + 1 }] }
    }
}
let xs = Count{ 1 }.take(5)",
        "[1, 2]",
    );
}

fn paused_list(body: &str, expected: &str) {
    let mut bindings = Bindings::new();
    bindings.defer_all();
    let program = program(
        &format!("extern fn accept(): Bool\n{body}\n[xs, xs]"),
        bindings,
    );
    let Stop::Finished(Ok(root)) = program.request(Want::Look(program.root())).run() else {
        panic!("the outer list does not need its items")
    };
    let Some(View::List(items)) = root.view() else {
        panic!("a pair of lists")
    };
    let identity = items[0].identity();
    let Stop::Waiting(first) = program.request(Want::Complete(items[0].clone())).run() else {
        panic!("the list should wait for the operation in {body}")
    };
    let mut again = program.request(Want::Complete(items[1].clone()));
    let Stop::Waiting(next) = again.run() else {
        panic!("the other list should wait for the same operation")
    };
    assert_eq!(first.len(), 1);
    assert_eq!(next.len(), 1);
    assert_eq!(first[0].call, next[0].call);
    first[0].take_fulfil().unwrap().value(Value::Bool(false));
    let Stop::Finished(Ok(list)) = again.run() else {
        panic!("the rest should be available")
    };
    assert_eq!(
        Value::from_gcsl(&list).unwrap().to_string(),
        expected,
        "{body}"
    );
    assert_eq!(items[0].identity(), identity);
    let Stop::Finished(Ok(whole)) = program.request(Want::Complete(root)).run() else {
        panic!("both uses should share the completed rest")
    };
    assert_eq!(
        Value::from_gcsl(&whole).unwrap().to_string(),
        format!("[{expected}, {expected}]"),
        "{body}"
    );
}

fn raw(text: &str) -> Value {
    let origin = program(text, Bindings::nothing());
    let Stop::Finished(Ok(root)) = origin.request(Want::Complete(origin.root())).run() else {
        panic!("expected to read a value")
    };
    Value::from_gcsl(&root).unwrap()
}

#[test]
fn raw_objects_with_hidden_definitions_need_a_handle() {
    let destination = program("1", Bindings::nothing());
    let suite = raw(
        "defkind test<R>(_name: String, body: () -> R) -> R { body() }\nlet suite = { test boots() { 1 }; size = 2 }\nsuite",
    );
    assert_eq!(suite.to_string(), "{ size = 2 }");
    for value in [
        suite.clone(),
        Value::list([suite.clone()]),
        Value::object([(Key::from_value(suite), Value::None)]),
    ] {
        assert!(matches!(
            destination.handle(value),
            Err(MakeError::ForeignValue)
        ));
    }
    assert!(destination.handle(raw("{ size = 2 }")).is_ok());
}

#[test]
fn raw_object_keys_obey_the_same_mark_rules_as_fields() {
    let destination = program("1", Bindings::nothing());
    let foreign = raw("type Port = distinct Int\nPort{ 20 }");
    let keyed = |key| Value::object([(Key::from_value(key), Value::None)]);
    assert!(matches!(
        destination.handle(keyed(foreign)),
        Err(MakeError::ForeignValue)
    ));
    assert!(destination.handle(keyed(Value::from(20_i64))).is_ok());
}

#[test]
fn a_deferred_answer_checks_the_keys_of_nested_objects() {
    let mut bindings = Bindings::new();
    bindings.defer_all();
    let destination = program("extern fn read(): Any\nread()", bindings);
    let foreign = raw("type Port = distinct Int\nPort{ 20 }");
    let mut request = destination.request(Want::Complete(destination.root()));
    let Stop::Waiting(calls) = request.run() else {
        panic!("the deferred call should wait")
    };
    let object = Value::object([(Key::from_value(foreign), Value::None)]);
    calls[0].take_fulfil().unwrap().value(Value::list([object]));
    let Stop::Finished(Err(failure)) = request.run() else {
        panic!("a raw answer cannot carry an undeclared mark")
    };
    assert!(failure.diagnostic.message.contains("another program"));
}

#[test]
fn a_host_can_submit_a_large_shared_graph_as_plain_data() {
    let destination = program("1", Bindings::nothing());
    let mut data = Value::from(7_i64);
    for _ in 0..64 {
        data = Value::list([data.clone(), data]);
    }
    assert!(destination.handle(data).is_ok());
}
