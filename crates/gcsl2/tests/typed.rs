//! Typed host operations and calls back into a program.

#[path = "support/replay.rs"]
mod replay;

use replay::{RequestForTest, TestRequest as Request};

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use gcsl2::{
    Answer, Bindings, Callable, FromGcsl, HostData, Identity, IntoError, Load, Loaded, MakeError,
    MemoryHost, Mismatch, Need, Operation, OperationCall, Options, Pending, Program, Sequential,
    Stop, Value, View, Want,
};

fn load(bindings: Bindings, text: &str) -> Loaded {
    Program::load_text(
        Load {
            files: Arc::new(MemoryHost::new()),
            options: Options::new(),
            module_name: Some("test"),
            jobs: &Sequential,
            bindings,
        },
        "input.gcsls",
        text,
    )
}

fn program(loaded: Loaded) -> Program {
    assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
    loaded.program.expect("a checked program")
}

fn drive(mut request: Request) -> Result<gcsl2::Handle, gcsl2::Failure> {
    loop {
        match request.run() {
            Stop::Finished(result) => return result,
            Stop::Waiting(demands) => {
                let (wake, wait) = mpsc::channel();
                for demand in demands {
                    let wake = wake.clone();
                    demand.on_settled(move || {
                        let _ = wake.send(());
                    });
                }
                wait.recv_timeout(Duration::from_secs(5))
                    .expect("the host gives an answer");
            }
        }
    }
}

fn show(handle: &gcsl2::Handle) -> String {
    Value::from_gcsl(handle).unwrap().to_string()
}

#[test]
fn typed_and_raw_operations_agree_on_scalar_and_structural_conversions() {
    #[expect(
        clippy::too_many_arguments,
        reason = "exercises all eight supported parameters"
    )]
    fn calculate(
        a: bool,
        b: i64,
        c: f64,
        d: String,
        e: Arc<str>,
        f: Vec<i64>,
        g: Option<i64>,
        h: BTreeMap<String, i64>,
    ) -> Vec<String> {
        vec![format!("{a} {b} {c} {d} {e}"), format!("{f:?} {g:?} {h:?}")]
    }
    struct Raw;
    impl Operation for Raw {
        fn needs(&self) -> &[Need] {
            &[
                Need::Look,
                Need::Look,
                Need::Look,
                Need::Look,
                Need::Look,
                Need::Parts(&Need::Look),
                Need::Look,
                Need::Parts(&Need::Look),
            ]
        }
        fn call(&self, call: &OperationCall<'_>) -> Answer {
            let [a, b, c, d, e, f, g, h] = call.args() else {
                panic!("eight arguments");
            };
            Answer::Value(Value::list(
                calculate(
                    FromGcsl::from_gcsl(a).unwrap(),
                    FromGcsl::from_gcsl(b).unwrap(),
                    FromGcsl::from_gcsl(c).unwrap(),
                    FromGcsl::from_gcsl(d).unwrap(),
                    FromGcsl::from_gcsl(e).unwrap(),
                    FromGcsl::from_gcsl(f).unwrap(),
                    FromGcsl::from_gcsl(g).unwrap(),
                    FromGcsl::from_gcsl(h).unwrap(),
                )
                .into_iter()
                .map(Value::from),
            ))
        }
    }
    let text = "extern fn calculate(a: Bool, b: Int, c: Float, d: String, e: String, f: List<Int>, g: Int?, h: { [String]: Int }): List<String>\n\
                calculate(true, 2, 3.5, \"d\", \"e\", [6, 7], none, { m = 8 })";
    let result = |binding| {
        let program = program(load(binding, text));
        show(&drive(program.test_request(Want::Complete(program.root()))).unwrap())
    };
    let mut raw = Bindings::new();
    raw.operation("test:calculate", Raw);
    let mut typed = Bindings::new();
    typed.function("test:calculate", calculate);
    let expected = result(raw);
    assert!(expected.contains("true 2 3.5 d e"));
    assert!(expected.contains("[6, 7] None"));
    assert_eq!(result(typed), expected);
}

#[test]
fn typed_collections_keep_payload_types_and_method_receivers() {
    let numbers = program(load(
        Bindings::new(),
        "type Series = distinct List<Int>
         type Wrapped = distinct Series
         Wrapped{ Series{ [4, 5, 6] } }",
    ));
    let root = drive(numbers.test_request(Want::Complete(numbers.root()))).unwrap();
    assert_eq!(Vec::<i64>::from_gcsl(&root).unwrap(), [4, 5, 6]);
    let parts = Vec::<gcsl2::Handle>::from_gcsl(&root).unwrap();
    assert!(parts.iter().all(|h| matches!(h.ty(), gcsl2::RtType::Int)));
    let saved: Vec<_> = parts.iter().map(|h| i64::from_gcsl(h).unwrap()).collect();
    assert_eq!(saved, [4, 5, 6]);

    let row = program(load(
        Bindings::new(),
        "type Row = distinct { x: Int; get: (): Int }
         Row{ x = 8; fn get(): Int { this.x } }",
    ));
    let root = drive(row.test_request(Want::Look(row.root()))).unwrap();
    let mut fields = BTreeMap::<String, gcsl2::Handle>::from_gcsl(&root).unwrap();
    let method = drive(row.test_request(Want::Look(fields.remove("get").unwrap()))).unwrap();
    let result = drive(row.test_request(Want::Call {
        callable: Callable::from_gcsl(&method).unwrap(),
        args: vec![],
    }))
    .unwrap();
    assert_eq!(i64::from_gcsl(&result).unwrap(), 8);
}

#[test]
fn typed_collections_stop_at_the_first_refusal_in_source_order() {
    #[derive(Debug)]
    struct Item;
    impl FromGcsl for Item {
        const NEED: Need = Need::Look;
        fn accepts() -> gcsl2::HostType {
            gcsl2::HostType::Int
        }
        fn from_gcsl(handle: &gcsl2::Handle) -> Result<Self, Mismatch> {
            match i64::from_gcsl(handle)? {
                1 => Ok(Self),
                2 => Err(Mismatch::new("first refusal")),
                _ => panic!("the host must not convert the next item"),
            }
        }
    }
    for (text, object) in [("[1, 2, 3]", false), ("{ z = 1; y = 2; a = 3 }", true)] {
        let p = program(load(Bindings::new(), text));
        let root = drive(p.test_request(Want::Complete(p.root()))).unwrap();
        let error = if object {
            BTreeMap::<String, Item>::from_gcsl(&root).unwrap_err()
        } else {
            Vec::<Item>::from_gcsl(&root).unwrap_err()
        };
        assert_eq!(error.to_string(), "first refusal");
    }
}

#[test]
fn a_typed_operation_reports_all_argument_demands_before_it_runs() {
    let text = "extern fn read(n: Int): Int\nextern fn sum(values: List<Int>, extra: Int): Int\nsum([read(1), read(2)], read(3))";
    for typed in [false, true] {
        struct RawSum;
        impl Operation for RawSum {
            fn needs(&self) -> &[Need] {
                &[Need::Parts(&Need::Look), Need::Look]
            }
            fn call(&self, call: &OperationCall<'_>) -> Answer {
                let values = Vec::<i64>::from_gcsl(&call.args()[0]).unwrap();
                let extra = i64::from_gcsl(&call.args()[1]).unwrap();
                Answer::Value((values.into_iter().sum::<i64>() + extra).into())
            }
        }
        let mut bindings = Bindings::new();
        bindings.defer_all();
        if typed {
            bindings.function("test:sum", |values: Vec<i64>, extra: i64| {
                values.into_iter().sum::<i64>() + extra
            });
        } else {
            bindings.operation("test:sum", RawSum);
        }
        let program = program(load(bindings, text));
        let mut request = program.test_request(Want::Look(program.root()));
        let Stop::Waiting(demands) = request.run() else {
            panic!("the arguments must wait");
        };
        assert_eq!(demands.len(), 3);
        let mut values = Vec::new();
        for demand in demands {
            let call = demand.deferred_call().unwrap();
            assert_eq!(call.operation().name.as_ref(), "test:read");
            let arg = drive(program.test_request(Want::Look(call.args()[0].clone()))).unwrap();
            let number = i64::from_gcsl(&arg).unwrap();
            values.push(number);
            demand.take_fulfil().unwrap().value(number);
        }
        values.sort_unstable();
        assert_eq!(values, [1, 2, 3]);
        assert!(matches!(request.run(), Stop::Finished(Ok(handle)) if show(&handle) == "6"));
    }
}

#[test]
fn an_extern_pattern_still_passes_one_whole_argument_to_the_host() {
    let mut bindings = Bindings::new();
    bindings.function("test:sum", |xs: Vec<i64>, ys: Vec<i64>| {
        assert!(ys.is_empty());
        xs.into_iter().sum::<i64>()
    });
    let program = program(load(
        bindings,
        "extern fn sum([a, b]: List<Int>, []: List<Int>): Int\nsum([20, 22], [])",
    ));
    assert_eq!(
        show(&drive(program.test_request(Want::Look(program.root()))).unwrap()),
        "42"
    );
}

#[test]
fn a_vector_of_handles_keeps_its_items_lazy() {
    let mut bindings = Bindings::new();
    bindings.function("test:count", |values: Vec<gcsl2::Handle>| {
        assert!(values.iter().all(|value| value.view().is_none()));
        values.len() as i64
    });
    bindings.defer_all();
    let program = program(load(
        bindings,
        "extern fn read(): Int\nextern fn count(values: List<Int>): Int\ncount([read(), read()])",
    ));
    assert_eq!(
        show(&drive(program.test_request(Want::Look(program.root()))).unwrap()),
        "2"
    );
}

#[test]
fn a_typed_list_reports_the_first_failed_item_even_if_its_answer_is_last() {
    let mut bindings = Bindings::new();
    bindings.defer_all();
    bindings.function("test:sum", |_: Vec<i64>| -> i64 {
        panic!("the list failed before the callback")
    });
    let p = program(load(
        bindings,
        "extern fn read(i: Int): Int throws Error::Message
         extern fn sum(xs: List<Int>): Int
         sum([1, read(2), 3, read(4)])",
    ));
    let Stop::Waiting(calls) = p.test_request(Want::Look(p.root())).run() else {
        panic!("both reads are pending")
    };
    let mut answers = BTreeMap::new();
    for pending in calls {
        let call = pending.deferred_call().unwrap();
        let arg = drive(p.test_request(Want::Look(call.args()[0].clone()))).unwrap();
        answers.insert(
            i64::from_gcsl(&arg).unwrap(),
            pending.take_fulfil().unwrap(),
        );
    }
    for (i, message) in [(4, "last item"), (2, "first item")] {
        answers
            .remove(&i)
            .unwrap()
            .error(p.make("prelude:Error::Message", message.into()).unwrap());
    }
    let error = drive(p.test_request(Want::Look(p.root()))).unwrap_err();
    assert_eq!(error.diagnostic.message, "first item");
}

#[test]
fn preparing_a_lazy_list_resumes_its_length_without_reading_the_items() {
    struct Count;
    impl Operation for Count {
        fn needs(&self) -> &[Need] {
            &[Need::Look]
        }
        fn call(&self, call: &OperationCall<'_>) -> Answer {
            let items = Vec::<gcsl2::Handle>::from_gcsl(&call.args()[0]).unwrap();
            Answer::Value(count(items).into())
        }
    }
    fn count(items: Vec<gcsl2::Handle>) -> i64 {
        assert!(items.iter().all(|item| item.view().is_none()));
        items.len() as i64
    }
    for typed in [true, false] {
        let mut bindings = Bindings::new();
        bindings.defer_all();
        if typed {
            bindings.function("test:count", count);
        } else {
            bindings.operation("test:count", Count);
        }
        let p = program(load(
            bindings,
            "extern fn select(i: Int): Bool
             extern fn read(i: Int): Int
             extern fn count(xs: List<Int>): Int
             let xs = (0..4).toList().filter(i => select(i)).map(i => read(i))
             count(xs)",
        ));
        for i in 0..4 {
            let Stop::Waiting(calls) = p.test_request(Want::Look(p.root())).run() else {
                panic!("the length still depends on select")
            };
            let [pending] = calls.as_slice() else {
                panic!("only the next filter predicate should be needed")
            };
            let call = pending.deferred_call().unwrap();
            assert_eq!(call.operation().name.as_ref(), "test:select");
            // Resume from a fresh request each time.
            pending
                .take_fulfil()
                .unwrap()
                .value(Value::Bool(i % 2 == 0));
        }
        let result = drive(p.test_request(Want::Look(p.root()))).unwrap();
        assert_eq!(i64::from_gcsl(&result).unwrap(), 2);
    }
}

#[test]
fn a_typed_binding_mismatch_is_a_load_error_at_its_declaration() {
    for tail in ["scale(2)", "0"] {
        let mut bindings = Bindings::new();
        bindings.function("test:scale", |text: String| text.len() as i64);
        let loaded = load(
            bindings,
            &format!("extern fn scale(value: Int): Int\n{tail}"),
        );
        assert!(loaded.program.is_none(), "{tail}: {:?}", loaded.diagnostics);
        let problem = loaded
            .diagnostics
            .iter()
            .find(|diagnostic| diagnostic.is_error())
            .unwrap();
        assert!(
            problem.message.contains("does not fit its declaration"),
            "{problem:?}"
        );
        let span = problem.primary.span;
        assert_eq!(
            &loaded.sources.file(span.file).text()
                [usize::from(span.range.start())..usize::from(span.range.end())],
            "scale"
        );
    }
}

#[test]
fn a_typed_map_rejects_declared_fields_of_the_wrong_type_or_key() {
    for ty in ["{ word: String }", "{ [1]: Int }"] {
        let mut bindings = Bindings::new();
        bindings.function("test:count", |values: BTreeMap<String, i64>| {
            values.len() as i64
        });
        let loaded = load(bindings, &format!("extern fn count(values: {ty}): Int\n0"));
        assert!(loaded.program.is_none(), "{ty}: {:?}", loaded.diagnostics);
    }
}

#[test]
fn a_typed_map_of_callables_takes_fields_its_type_gives_by_their_key() {
    // The fields are not computed, so their type comes from the map's.
    let mut bindings = Bindings::new();
    bindings.function("test:count", |values: BTreeMap<String, Callable>| {
        values.len() as i64
    });
    let program = program(load(
        bindings,
        "extern fn count(values: { [String]: () -> Int }): Int\ncount({ a = () => 1 })",
    ));
    let result = drive(program.test_request(Want::Complete(program.root())));
    assert_eq!(show(&result.unwrap()), "1");
}

#[test]
fn constructing_distinct_and_error_values_checks_the_payload_and_seal() {
    let program = program(load(
        Bindings::new(),
        "type Port = distinct Int\ntype Error::BadPort = { port: Int }\ntype Token = sealed distinct String\n0",
    ));
    let port = program.make("test:Port", Value::from(80_i64)).unwrap();
    assert_eq!(port.to_string(), "Port{ 80 }");
    assert_eq!(
        program.make("test:Port", Value::Bool(true)).unwrap_err(),
        MakeError::Payload("test:Port".to_owned())
    );
    let error = program
        .make(
            "test:Error::BadPort",
            Value::object([("port", 0_i64.into())]),
        )
        .unwrap();
    assert!(error.to_string().contains("Error::BadPort"));
    assert_eq!(
        program.make("test:Token", "secret".into()).unwrap_err(),
        MakeError::Sealed("test:Token".to_owned())
    );
}

fn callback_pair(source: &str) -> (Program, Callable, gcsl2::Handle) {
    let p = program(load(Bindings::new(), source));
    let root = drive(p.test_request(Want::Look(p.root()))).unwrap();
    let Some(View::Object(fields)) = root.view() else {
        panic!("expected an object with run and arg")
    };
    let field = |name| {
        fields
            .iter()
            .find(|(key, _)| key.is(name))
            .unwrap()
            .1
            .clone()
    };
    let function = drive(p.test_request(Want::Look(field("run")))).unwrap();
    let Some(View::Callable(function)) = function.view() else {
        panic!("expected a callable")
    };
    (p, function, field("arg"))
}

#[test]
fn a_host_argument_needs_the_right_callback_types_and_state_slots() {
    for source in [
        "fn apply(f: (Any): Int): Int { f(1) }
         fn take(g: (): Int): Int { g() }
         { run = apply; arg = take }",
        "fn apply(f: ((): Int): Int): Int { f(() => 1) }
         fn take(_g: Any): Int { 0 }
         let t: Any = take
         { run = apply; arg = t }",
        "fn apply(f: (Int): Int): Int { f(1) }
         fn take(g: String): Int { g.len() }
         let t: Any = take
         { run = apply; arg = t }",
        "fn apply(f: (Int): String): Int { f(1).len() }
         fn take(g: Int): Int { g }
         let t: Any = take
         { run = apply; arg = t }",
        "{ run = String.len; arg = 1 }",
    ] {
        let (p, callable, arg) = callback_pair(source);
        let failure = drive(p.test_request(Want::Call {
            callable,
            args: vec![arg],
        }))
        .unwrap_err();
        assert!(
            failure.diagnostic.primary.message.contains("does not fit"),
            "{source}: {failure:?}"
        );
    }
}

#[test]
fn a_host_can_supply_callbacks_with_defaults_aliases_and_erased_types() {
    for (source, expected) in [
        (
            "fn apply(f: (Int): Int): Int { f(1) }
          fn take(g: Int, more: Int = 4): Int { g + more }
          let t: Any = take
          { run = apply; arg = t }",
            5,
        ),
        (
            "type Callback<T> = (): T
          fn apply(f: (Callback<Int>): Int): Int { f(() => 9) }
          fn take(g: Callback<Int>): Int { g() }
          let t: Any = take
          { run = apply; arg = t }",
            9,
        ),
        (
            "type Callback<T> = (): T
          fn apply(f: (Callback<Int>): Int): Int { f(() => 9) }
          fn take<T>(g: Callback<T>): T { g() }
          { run = apply; arg = take<Int> }",
            9,
        ),
        (
            "fn apply(f: (String): Int): Int { f(\"abc\") }
          let t: Any = String.len
          { run = apply; arg = t }",
            3,
        ),
    ] {
        let (p, callable, arg) = callback_pair(source);
        let result = drive(p.test_request(Want::Call {
            callable,
            args: vec![arg],
        }))
        .unwrap();
        assert_eq!(i64::from_gcsl(&result).unwrap(), expected);
    }
}

fn echo_handle(source: &str, deferred: bool) -> Result<gcsl2::Handle, gcsl2::Failure> {
    struct Echo;
    impl Operation for Echo {
        fn needs(&self) -> &[Need] {
            &[]
        }
        fn call(&self, call: &OperationCall<'_>) -> Answer {
            Answer::Handle(call.args()[0].clone())
        }
    }
    let mut bindings = Bindings::new();
    if deferred {
        bindings.defer_all();
    } else {
        bindings.operation("test:echo", Echo);
    }
    let p = program(load(bindings, source));
    let mut req = p.test_request(Want::Complete(p.root()));
    if deferred {
        let Stop::Waiting(calls) = req.run() else {
            panic!("deferred call")
        };
        let arg = calls[0].deferred_call().unwrap().args()[0].clone();
        calls[0].take_fulfil().unwrap().handle(arg);
    }
    drive(req)
}

#[test]
fn a_forwarded_callback_still_converts_to_its_specialized_parameter() {
    let source = "fn id<T>(x: T): T { x }
                  extern fn echo(escaping f: (Int): Float): (Int): Float
                  echo(id<Float>)(4) + 0.5";
    for deferred in [false, true] {
        let result = echo_handle(source, deferred).unwrap();
        assert_eq!(f64::from_gcsl(&result).unwrap(), 4.5);
    }
}

#[test]
fn forwarded_handles_keep_checked_generic_callbacks() {
    for deferred in [false, true] {
        for source in [
            "extern fn echo(escaping f: (Int): Int): (Int): Int
             echo(id<Int>)(4)",
            "type Callback = (): Int
             type Wrapper<T> = (T): T
             extern fn echo(escaping f: Wrapper<Callback>): Wrapper<Callback>
             echo(id<Callback>)(() => 4)()",
            "extern fn echo(v: { f: (Int): Int }): { f: (Int): Int }
             echo({ f = id<Int> }).f(4)",
        ] {
            let source = format!("fn id<T>(x: T): T {{ x }}\n{source}");
            let result = echo_handle(&source, deferred).unwrap();
            assert_eq!(i64::from_gcsl(&result).unwrap(), 4);
        }
    }
}

#[test]
fn checking_a_forwarded_generic_can_suspend_before_the_callable_is_ready() {
    let mut bindings = Bindings::new();
    bindings.defer_all();
    let p = program(load(
        bindings,
        "fn id<T>(x: T): T { x }
         extern fn select(): Bool
         extern fn echo(escaping f: (Int): Int): (Int): Int
         fn choose(): (Int): Int { if select() { id<Int> } else { (x: Int) => x + 1 } }
         echo(choose())(4)",
    ));
    let mut req = p.test_request(Want::Complete(p.root()));
    let Stop::Waiting(first) = req.run() else {
        panic!("expected echo")
    };
    assert_eq!(first.len(), 1);
    let call = first[0].deferred_call().unwrap();
    assert_eq!(call.operation().name.as_ref(), "test:echo");
    first[0]
        .take_fulfil()
        .unwrap()
        .handle(call.args()[0].clone());
    let Stop::Waiting(next) = req.run() else {
        panic!("expected select")
    };
    assert_eq!(next.len(), 1);
    assert_eq!(
        next[0].deferred_call().unwrap().operation().name.as_ref(),
        "test:select"
    );
    next[0].take_fulfil().unwrap().value(true);
    assert_eq!(i64::from_gcsl(&drive(req).unwrap()).unwrap(), 4);
}

#[test]
fn a_host_cannot_answer_with_a_callback_of_the_wrong_type() {
    for deferred in [false, true] {
        for source in [
            "extern fn echo(escaping f: (String): Int): (Int): Int
             fn length(s: String): Int { s.len() }
             echo(length)(1)",
            "extern fn echo(escaping f: (Int): Int): (Int): Float
             fn id<T>(x: T): T { x }
             echo(id<Int>)(1)",
            "extern fn echo(v: { f: (String): String }): { f: (Int): Int }
             fn id<T>(x: T): T { x }
             echo({ f = id<String> }).f(1)",
            "type Callback = (): Int
             extern fn echo(escaping f: (escaping Callback): Callback): (Callback): Callback
             fn id<T>(x: T): T { x }
             echo(id<Callback>)(() => 4)()",
            "extern fn echo(f: Any): (Int): Int
             fn id<T>(x: T): T { x }
             echo(id<Int>)(1)",
        ] {
            let failure = echo_handle(source, deferred).unwrap_err();
            assert!(
                failure.diagnostic.message.contains("echo"),
                "{source}: {failure:?}"
            );
        }
    }
}

#[test]
fn a_checked_callback_does_not_skip_or_reorder_other_answer_fields() {
    for deferred in [false, true] {
        let failure = echo_handle(
            "fn id<T>(x: T): T { x }
             type Packet = { f: (Int): Int; first: Int; later: Int }
             extern fn echo(v: Packet): Packet
             echo({ f = id<Int>; first = throw \"first\"; later = throw \"later\" }).f(4)",
            deferred,
        )
        .unwrap_err();
        assert_eq!(failure.diagnostic.message, "first");
    }
}

#[test]
fn host_calls_check_the_selected_instance_and_return_its_value() {
    for (source, expected) in [
        (
            "fn length(s: String): Int { s.len() }
          { run = length; arg = \"abc\" }",
            "3",
        ),
        (
            "type Name = String
          fn length<T: Name>(s: T): Int { s.len() }
          { run = length<Name>; arg = \"abcd\" }",
            "4",
        ),
        (
            "type Callback<T> = (): T
          fn apply<T>(f: Callback<T>): T { f() }
          let action: Any = () => 7
          { run = apply<Int>; arg = action }",
            "7",
        ),
        (
            "fn identity<T>(x: T): T { x }
          { run = identity<Float>; arg = 1 }",
            "1.0",
        ),
        (
            "fn identity<T>(x: T): T { x }
          { run = identity<[Float]>; arg = [1.0] }",
            "[1.0]",
        ),
        (
            "type Rec = (Rec): Int
          fn take(_g: Rec): Int { 2 }
          fn apply(_f: Rec): Int { 1 }
          let t: Any = take
          { run = apply; arg = t }",
            "1",
        ),
    ] {
        let (p, callable, arg) = callback_pair(source);
        let value = drive(p.test_request(Want::Call {
            callable,
            args: vec![arg],
        }))
        .unwrap();
        let value = drive(p.test_request(Want::Complete(value))).unwrap();
        assert_eq!(show(&value), expected, "{source}");
    }
}

#[test]
fn specializing_a_value_parameter_with_a_callback_keeps_it_escaping() {
    for (parameter, concrete, argument) in [
        ("T", "(): Int", "wrap"),
        ("T", "Callback", "wrap"),
        ("T", "Callback", "_erased"),
        ("Id<Id<T>>", "Id<Id<Callback>>", "_erased"),
        ("Second<Int, T>", "Second<String, Callback>", "_erased"),
    ] {
        let (p, callable, arg) = callback_pair(&format!(
            "type Callback = (): Int
             type Id<T> = T
             type Second<A, B> = B
             type Wrapper<T> = ({parameter}): T
             fn wrap(escaping g: Callback): Callback {{ g }}
             fn apply(f: Wrapper<{concrete}>): Int {{ f(() => 4)() }}
             let _erased: Any = wrap
             {{ run = apply; arg = {argument} }}",
        ));
        let result = drive(p.test_request(Want::Call {
            callable,
            args: vec![arg],
        }))
        .unwrap();
        assert_eq!(i64::from_gcsl(&result).unwrap(), 4);
    }
}

#[test]
fn callback_alias_chains_preserve_direct_and_nested_parameter_selection() {
    for depth in [1, 7, 8, 9, 20] {
        let mut source = String::from(
            "type Id<T> = T
             type Second<X, Y> = Y
             type Pick<A, B> = Second<B, Id<A>>
             type F0 = Pick<(): Int, String>\n",
        );
        for index in 1..=depth {
            source.push_str(&format!("type F{index} = F{}\n", index - 1));
        }
        source.push_str(&format!(
            "fn apply(f: F{depth}): Int {{ f() }}
             {{ run = apply; arg = () => 11 }}",
        ));
        let (p, callable, arg) = callback_pair(&source);
        let result = drive(p.test_request(Want::Call {
            callable,
            args: vec![arg],
        }))
        .unwrap();
        assert_eq!(i64::from_gcsl(&result).unwrap(), 11);
    }
}

#[test]
fn a_call_only_parameter_cannot_stand_in_for_a_specialized_value_parameter() {
    let (p, callable, arg) = callback_pair(
        "type Callback = (): Int
         type Wrapper<T> = (T): T
         fn wrap(_g: Callback): Callback { () => 1 }
         fn apply(f: Wrapper<Callback>): Int { f(() => 4)() }
         let erased: Any = wrap
         { run = apply; arg = erased }",
    );
    let failure = drive(p.test_request(Want::Call {
        callable,
        args: vec![arg],
    }))
    .unwrap_err();
    assert!(failure.diagnostic.primary.message.contains("does not fit"));
}

#[test]
fn a_generic_host_call_can_return_a_callable_as_a_value() {
    let (p, callable, arg) = callback_pair(
        "type Callback = (): Int
         fn identity<T>(x: T): T { x }
         { run = identity<Callback>; arg = () => 9 }",
    );
    let result = drive(p.test_request(Want::Call {
        callable,
        args: vec![arg],
    }))
    .unwrap();
    let Some(View::Callable(callable)) = result.view() else {
        panic!("expected a callable")
    };
    let result = drive(p.test_request(Want::Call {
        callable,
        args: vec![],
    }))
    .unwrap();
    assert_eq!(i64::from_gcsl(&result).unwrap(), 9);
}

#[test]
fn the_host_cannot_invoke_a_generic_function_with_the_wrong_instance_arguments() {
    for source in [
        "type Name = String
         fn length<T: Name>(s: T): Int { s.len() }
         { run = length<Name>; arg = 1 }",
        "fn identity<T>(x: T): T { x }
         { run = identity<String>; arg = 1 }",
        "type Callback<T> = (): T
         fn apply<T>(f: Callback<T>): T { f() }
         { run = apply<Int>; arg = () => \"wrong\" }",
        "fn identity<T>(x: T): T { x }
         { run = identity<[Float]>; arg = [1] }",
    ] {
        let (p, callable, arg) = callback_pair(source);
        let failure = drive(p.test_request(Want::Call {
            callable,
            args: vec![arg],
        }))
        .unwrap_err();
        assert!(
            failure.diagnostic.primary.message.contains("does not fit"),
            "{source}: {failure:?}"
        );
    }
}

#[test]
fn erased_generic_callbacks_explain_how_to_keep_the_signature() {
    for source in [
        "fn length<T: String>(s: T): Int { s.len() }
         let erased: Any = length<String>
         { run = erased; arg = \"abc\" }",
        "fn identity<T>(x: T): T { x }
         fn apply(f: (Int): Int): Int { f(1) }
         let erased: Any = identity<Int>
         { run = apply; arg = erased }",
    ] {
        let (p, callable, arg) = callback_pair(source);
        let failure = drive(p.test_request(Want::Call {
            callable,
            args: vec![arg],
        }))
        .unwrap_err();
        let detail = &failure.diagnostic.primary.message;
        assert!(
            detail.contains("concrete callback signature"),
            "{source}: {failure:?}"
        );
        assert!(detail.contains("typed lambda"));
    }
    let (p, callable, arg) = callback_pair(
        "fn identity<T>(x: T): T { x }
         fn apply(f: (Int): Int): Int { f(1) }
         let erased: Any = (x: Int) => identity<Int>(x)
         { run = apply; arg = erased }",
    );
    let result = drive(p.test_request(Want::Call {
        callable,
        args: vec![arg],
    }))
    .unwrap();
    assert_eq!(i64::from_gcsl(&result).unwrap(), 1);
}

#[test]
fn host_calls_see_the_result_without_hidden_callback_state() {
    let (p, callable, arg) = callback_pair(
        "type Callback<T> = (): T
         fn apply(f: Callback<Int>, other: Callback<Int> = () => 4): Int { f() + other() }
         { run = apply; arg = () => 9 }",
    );
    for (args, expected) in [(vec![arg.clone()], 13), (vec![arg.clone(), arg], 18)] {
        let result = drive(p.test_request(Want::Call {
            callable: callable.clone(),
            args,
        }))
        .unwrap();
        assert_eq!(i64::from_gcsl(&result).unwrap(), expected);
    }
}

#[test]
fn projecting_a_host_call_keeps_the_failure_and_only_looks_one_level_deep() {
    for (ty, body, lazy) in [("Int", "f()", false), ("[Int]", "[f()]", true)] {
        let (p, callable, arg) = callback_pair(&format!(
            "fn apply(f: (): Int): {ty} {{ {body} }}
             {{ run = apply; arg = () => throw \"callback\" }}"
        ));
        let result = drive(p.test_request(Want::Call {
            callable,
            args: vec![arg],
        }));
        let failure = if lazy {
            let list = result.unwrap();
            assert!(matches!(list.view(), Some(View::List(_))));
            drive(p.test_request(Want::Complete(list))).unwrap_err()
        } else {
            result.unwrap_err()
        };
        assert_eq!(failure.diagnostic.message, "callback");
    }
}

#[test]
fn a_host_can_call_a_callable_with_arguments_including_rest_arguments() {
    let program = program(load(
        Bindings::new(),
        "fn sum(first: Int, ...rest: Int): Int { first + rest[0] + rest[1] }\nsum",
    ));
    let result = drive(program.test_request(Want::Look(program.root()))).unwrap();
    let Some(View::Callable(callable)) = result.view() else {
        panic!("expected a callable")
    };
    let args = [3_i64, 9, 12]
        .into_iter()
        .map(|n| program.handle(n.into()).unwrap())
        .collect();
    assert_eq!(
        show(
            &drive(program.test_request(Want::Call {
                callable: callable.clone(),
                args
            }))
            .unwrap()
        ),
        "24"
    );
    let failure = drive(program.test_request(Want::Call {
        callable,
        args: vec![program.handle("not an integer".into()).unwrap()],
    }))
    .unwrap_err();
    assert!(failure.diagnostic.message.contains("host could not call"));
}

#[test]
fn a_document_reader_infers_its_type_only_from_the_selected_witness() {
    for text in [
        r#"import "json"
import Data from "data"
let data: Data = json.parse("1")
data"#,
        r#"import "json"
type Config = { jobs: Int }
let n: Int = json.parse("{{\"jobs\": 4}}", into = Config).jobs
n"#,
        r#"import parse from "json"
let read = parse<Int>
let n: Int = read("2", into = Int)
n"#,
    ] {
        program(load(Bindings::new(), text));
    }
    for (text, expected) in [
        (
            r#"import "json"
let n: Int = json.parse("1")
n"#,
            "its value is a `Data`",
        ),
        (
            r#"import parse from "json"
parse<Int>("1")"#,
            "missing the parameter `into`",
        ),
        (
            r#"import parse from "json"
let read = parse<Int>
read("1")"#,
            "missing the parameter `into`",
        ),
        (
            r#"type Data = String
fn parse<T>(into: Type<T> = Data) { into }
parse()"#,
            "this default",
        ),
        (
            r#"extern "builtin" fn dataDecode<T>(value: Any, into: Type, allowExtra: Bool): T
dataDecode<Int>(1, String, false)"#,
            "does not fit the primitive",
        ),
    ] {
        let loaded = load(Bindings::new(), text);
        assert!(
            loaded.program.is_none()
                && loaded
                    .diagnostics
                    .iter()
                    .any(|d| d.message.contains(expected)),
            "{text}\n{:?}",
            loaded.diagnostics
        );
    }
}

#[test]
fn a_deferred_constructor_resumes_once_per_item_in_document_order() {
    let mut bindings = Bindings::new();
    bindings.defer_all();
    let p = program(load(
        bindings,
        r#"
import "json"
extern fn next(n: Int): Int
type Item = distinct Int
fn Item(n: Int): Item { Item{ next(n) } }
fn read(): List<Item> { json.parse("[1,2]", into = List<Item>) }
[read, read()]
"#,
    ));
    let result = drive(p.test_request(Want::Look(p.root()))).unwrap();
    let Some(View::List(result)) = result.view() else {
        panic!("expected a list")
    };
    let read = drive(p.test_request(Want::Look(result[0].clone()))).unwrap();
    let Some(View::Callable(read)) = read.view() else {
        panic!("expected a function")
    };
    assert_eq!(read.is_pure(), Some(false));
    for n in [1, 2] {
        let Stop::Waiting(calls) = p.test_request(Want::Look(result[1].clone())).run() else {
            panic!("the constructor needs a host operation")
        };
        let [pending] = calls.as_slice() else {
            panic!("one constructor at a time")
        };
        let call = pending.deferred_call().unwrap();
        assert_eq!(call.operation().name.as_ref(), "test:next");
        let arg = drive(p.test_request(Want::Look(call.args()[0].clone()))).unwrap();
        assert_eq!(i64::from_gcsl(&arg).unwrap(), n);
        pending.take_fulfil().unwrap().value(Value::from(n + 10));
    }
    let made = drive(p.test_request(Want::Look(result[1].clone()))).unwrap();
    assert_eq!(show(&made), "[Item{ 11 }, Item{ 12 }]");
}

#[test]
fn a_host_cannot_omit_the_witness_of_a_specialized_reader() {
    let program = program(load(
        Bindings::new(),
        "import parse from \"json\"\nparse<Int>",
    ));
    let handle = drive(program.test_request(Want::Look(program.root()))).unwrap();
    let Some(View::Callable(callable)) = handle.view() else {
        panic!("expected a callable")
    };
    let failure = drive(program.test_request(Want::Call {
        callable,
        args: vec![program.handle("1".into()).unwrap()],
    }))
    .unwrap_err();
    assert!(
        failure.diagnostic.message.contains("host could not call"),
        "{:?}",
        failure.diagnostic
    );
}

#[test]
fn a_host_call_still_converts_an_unprojected_record_argument() {
    let program = program(load(
        Bindings::new(),
        r#"type B = { tag: "b"; n: Float; flag?: Bool }
type A = { tag: "a"; n: Int; flag?: Bool }
fn read(x: B | A) { x.n }
read"#,
    ));
    let handle = drive(program.test_request(Want::Look(program.root()))).unwrap();
    let Some(View::Callable(callable)) = handle.view() else {
        panic!("expected a callable")
    };
    let input = Value::object([("tag", Value::from("b")), ("n", Value::from(2))]);
    let result = drive(program.test_request(Want::Call {
        callable,
        args: vec![program.handle(input).unwrap()],
    }))
    .unwrap();
    assert_eq!(show(&result), "2.0");
}

#[test]
fn a_host_calls_a_callable_with_its_arguments_converted_as_gcsl_would() {
    // As `both(1, [2], { x = 3; y = 4 })` would: integers to floats, and
    // the object to the one field its parameter has.
    let program = program(load(
        Bindings::new(),
        "fn both(a: Float, b: List<Float>, c: { x: Float }): { a: Float; b: List<Float>; c: { x: Float } } \
        { { a = a; b = b; c = c } }\nboth",
    ));
    let result = drive(program.test_request(Want::Look(program.root()))).unwrap();
    let Some(View::Callable(callable)) = result.view() else {
        panic!("expected a callable")
    };
    let args = vec![
        program.handle(1.into()).unwrap(),
        program.handle(Value::list([2.into()])).unwrap(),
        program
            .handle(Value::object([
                ("x", Value::from(3)),
                ("y", Value::from(4)),
            ]))
            .unwrap(),
    ];
    let result = drive(program.test_request(Want::Call { callable, args }));
    let result = drive(program.test_request(Want::Complete(result.unwrap()))).unwrap();
    assert_eq!(show(&result), "{ a = 1.0; b = [2.0]; c = { x = 3.0 } }");
}

#[test]
fn a_method_read_from_an_object_keeps_its_receiver_when_called() {
    let program = program(load(
        Bindings::new(),
        "let o = { x = 8; fn get(): Int { this.x } }\no",
    ));
    let result = drive(program.test_request(Want::Look(program.root()))).unwrap();
    let Some(View::Object(fields)) = result.view() else {
        panic!("expected an object")
    };
    let method = fields.into_iter().find(|(key, _)| key.is("get")).unwrap().1;
    let value = drive(program.test_request(Want::Look(method))).unwrap();
    let Some(View::Callable(callable)) = value.view() else {
        panic!("expected a callable")
    };
    let result = drive(program.test_request(Want::Call {
        callable,
        args: vec![],
    }))
    .unwrap();
    assert_eq!(show(&result), "8");
}

#[test]
fn a_host_can_run_an_escaping_thunk_after_answering_the_operation() {
    let saved = Arc::new(Mutex::new(None));
    let kept = saved.clone();
    let mut bindings = Bindings::new();
    bindings.function(
        "test:schedule",
        move |call: &OperationCall<'_>, _body: Callable| {
            *kept.lock().unwrap() = Some(call.keep(0).unwrap());
        },
    );
    let program = program(load(
        bindings,
        "extern fn schedule(escaping body: Thunk<Int>) -> {}\nlet n = 21\nschedule(n * 2)",
    ));
    drive(program.test_request(Want::Complete(program.root()))).unwrap();
    let callable = saved.lock().unwrap().take().unwrap();
    let result = drive(program.test_request(Want::Call {
        callable,
        args: vec![],
    }))
    .unwrap();
    assert_eq!(i64::from_gcsl(&result).unwrap(), 42);
}

#[test]
fn a_deferred_method_keeps_its_receiver_offset_and_each_calls_own_scope() {
    let mut bindings = Bindings::new();
    bindings.defer_all();
    let p = program(load(
        bindings,
        "type Callback = (): Int
         type Job = distinct Int
         impl Job {
             extern fn schedule(n: Int, first: Callback, escaping later: Callback): Int
         }
         [Job{ 4 }.schedule(1, () => 3, () => 9),
          Job{ 4 }.schedule(2, () => 5, () => 11)]",
    ));
    let mut request = p.test_request(Want::Complete(p.root()));
    let Stop::Waiting(calls) = request.run() else {
        panic!("expected deferred operations")
    };
    let mut scopes = BTreeMap::new();
    for demand in calls {
        let call = demand.deferred_call().unwrap();
        let index = drive(p.test_request(Want::Look(call.args()[1].clone()))).unwrap();
        assert!(call.keep(0).is_err());
        assert!(call.keep(1).is_err());
        assert!(call.keep(2).is_err());
        let first = Callable::from_gcsl(&call.args()[2]).unwrap();
        scopes.insert(
            i64::from_gcsl(&index).unwrap(),
            (first, call.keep(3).unwrap(), demand.take_fulfil().unwrap()),
        );
    }
    let invoke = |f: &Callable| {
        drive(p.test_request(Want::Call {
            callable: f.clone(),
            args: vec![],
        }))
        .map(|h| i64::from_gcsl(&h).unwrap())
    };
    for (index, expected) in [(1, 3), (2, 5)] {
        let (first, later, answer) = scopes.remove(&index).unwrap();
        assert_eq!(invoke(&first).unwrap(), expected);
        answer.value(index);
        let failure = invoke(&first).unwrap_err();
        assert!(failure.diagnostic.primary.message.contains("call-only"));
        assert_eq!(invoke(&later).unwrap(), expected + 6);
    }
    assert_eq!(show(&drive(request).unwrap()), "[1, 2]");
}

#[test]
fn a_call_only_callable_can_be_invoked_only_during_its_callback() {
    let saved = Arc::new(Mutex::new(None));
    let kept = saved.clone();
    let mut bindings = Bindings::new();
    bindings.function(
        "test:invoke",
        move |call: &OperationCall<'_>, body: Callable| -> i64 {
            assert!(call.keep(0).is_err());
            let result = drive(call.program().test_request(Want::Call {
                callable: body.clone(),
                args: vec![],
            }))
            .unwrap();
            *kept.lock().unwrap() = Some(body);
            i64::from_gcsl(&result).unwrap()
        },
    );
    let program = program(load(
        bindings,
        "extern fn invoke(body: (): Int): Int\ninvoke(() => 3)",
    ));
    assert_eq!(
        show(&drive(program.test_request(Want::Look(program.root()))).unwrap()),
        "3"
    );
    let callable = saved.lock().unwrap().take().unwrap();
    let error = drive(program.test_request(Want::Call {
        callable,
        args: vec![],
    }))
    .unwrap_err();
    assert!(error.error.is_none());
    assert!(error.diagnostic.primary.message.contains("call-only"));
}

struct Vm(i64);

impl HostData for Vm {
    fn identity(&self) -> Identity {
        Identity::from_bytes(&self.0.to_le_bytes())
    }
    fn debug(&self) -> String {
        format!("Vm({})", self.0)
    }
}

struct BootFailed(String);

impl IntoError for BootFailed {
    fn error_type() -> Option<&'static str> {
        Some("vm:Error::BootFailed")
    }
    fn into_error(self, program: &Program) -> Result<Answer, Mismatch> {
        program
            .make(
                "vm:Error::BootFailed",
                Value::object([("reason", self.0.into())]),
            )
            .map(Answer::Error)
            .map_err(|error| Mismatch::new(error.to_string()))
    }
}

type VmJobs = Arc<Mutex<HashMap<gcsl2::CallId, replay::Job>>>;

fn drive_vm(mut request: Request, jobs: &VmJobs) -> Result<gcsl2::Handle, gcsl2::Failure> {
    loop {
        match request.run() {
            Stop::Finished(result) => return result,
            Stop::Waiting(demands) => {
                // The host starts work after seeing the demand, making the
                // pending stops independent of how fast a worker runs.
                for demand in demands {
                    let job = jobs
                        .lock()
                        .unwrap()
                        .remove(&demand.call)
                        .expect("a job for the demand");
                    std::thread::spawn(job).join().unwrap();
                }
            }
        }
    }
}

#[test]
fn the_vm_host_runs_escaping_bodies_and_forwards_their_values_and_failures() {
    let files = MemoryHost::new().with_module("vm", "/vm").with_file(
        "/vm/mod.gcsl",
        "extern type Vm\ntype Error::BootFailed = { reason: String }\n\
                                  extern fn boot(image: String) -> Vm throws Error::BootFailed\n\
                                  extern fn compile(source: String): String\n\
                                  extern fn id(machine: Vm): Int\n\
                                  extern fn sealed<R>(escaping body: () -> R): R",
    );
    for typed in [false, true] {
        let mut bindings = Bindings::new();
        bindings.extern_type::<Vm>("vm:Vm");
        let boot = |image: String| {
            image
                .parse::<i64>()
                .map(|id| Arc::new(Vm(id)))
                .map_err(|_| BootFailed(image))
        };
        let jobs = VmJobs::default();
        // The driver owns the queue. A queued request can own the program
        // and its bindings while the driver waits for a demand.
        let compile_jobs = Arc::downgrade(&jobs);
        let compile = move |call: &OperationCall<'_>, source: String| -> Pending {
            let (pending, fulfil) = call.pending();
            compile_jobs.upgrade().unwrap().lock().unwrap().insert(
                call.id(),
                Box::new(move || fulfil.value(format!("{source}.img"))),
            );
            pending
        };
        let sealed_jobs = Arc::downgrade(&jobs);
        let sealed = move |call: &OperationCall<'_>, body: Callable| -> Pending {
            assert!(call.keep(0).is_ok());
            let (pending, fulfil) = call.pending();
            let request = call.program().test_request(Want::Call {
                callable: body,
                args: vec![],
            });
            let jobs = sealed_jobs.clone();
            sealed_jobs.upgrade().unwrap().lock().unwrap().insert(
                call.id(),
                Box::new(move || match drive_vm(request, &jobs.upgrade().unwrap()) {
                    Ok(value) => fulfil.handle(value),
                    Err(failure) => fulfil.failure(failure),
                }),
            );
            pending
        };
        if typed {
            bindings
                .function("vm:boot", boot)
                .function("vm:compile", compile)
                .function("vm:id", |machine: Arc<Vm>| machine.0)
                .function("vm:sealed", sealed);
        } else {
            struct Look<F>(F);
            impl<F: Fn(&OperationCall<'_>) -> Answer + Send + Sync + 'static> Operation for Look<F> {
                fn needs(&self) -> &[Need] {
                    &[Need::Look]
                }
                fn call(&self, call: &OperationCall<'_>) -> Answer {
                    (self.0)(call)
                }
            }
            bindings.operation(
                "vm:boot",
                Look(move |call: &OperationCall<'_>| {
                    match boot(String::from_gcsl(&call.args()[0]).unwrap()) {
                        Ok(vm) => Answer::Value(call.program().wrap(vm).unwrap()),
                        Err(error) => error.into_error(call.program()).unwrap(),
                    }
                }),
            );
            bindings.operation(
                "vm:compile",
                Look(move |call: &OperationCall<'_>| {
                    Answer::Pending(compile(call, String::from_gcsl(&call.args()[0]).unwrap()))
                }),
            );
            bindings.operation(
                "vm:id",
                Look(|call: &OperationCall<'_>| {
                    Answer::Value(Arc::<Vm>::from_gcsl(&call.args()[0]).unwrap().0.into())
                }),
            );
            bindings.operation("vm:sealed", move |call: &OperationCall<'_>| {
                Answer::Pending(sealed(call, call.keep(0).unwrap()))
            });
        }
        let text = "import \"vm\"\n\
                    known = vm.sealed(() => vm.compile(\"kernel\"))\n\
                    machine = vm.id(vm.boot(\"12\"))\n\
                    broken = try vm.boot(\"bad\") catch \"could not boot\"\n\
                    failure = try vm.sealed(() => throw \"boot failed in the body\") catch \"caught\"";
        let program = program(Program::load_text(
            Load {
                files: Arc::new(files.clone()),
                options: Options::new(),
                module_name: None,
                jobs: &Sequential,
                bindings,
            },
            "build.gcsls",
            text,
        ));
        let value =
            show(&drive_vm(program.test_request(Want::Complete(program.root())), &jobs).unwrap());
        assert_eq!(
            value,
            "{ known = \"kernel.img\"; machine = 12; broken = \"could not boot\"; failure = \"caught\" }"
        );
    }
}

#[test]
fn earlier_typed_cases_agree_across_eight_request_threads() {
    replay::compare(&[
        (
            stringify!(typed_and_raw_operations_agree_on_scalar_and_structural_conversions),
            typed_and_raw_operations_agree_on_scalar_and_structural_conversions,
        ),
        (
            stringify!(a_typed_operation_reports_all_argument_demands_before_it_runs),
            a_typed_operation_reports_all_argument_demands_before_it_runs,
        ),
        (
            stringify!(a_vector_of_handles_keeps_its_items_lazy),
            a_vector_of_handles_keeps_its_items_lazy,
        ),
        (
            stringify!(a_typed_list_reports_the_first_failed_item_even_if_its_answer_is_last),
            a_typed_list_reports_the_first_failed_item_even_if_its_answer_is_last,
        ),
        (
            stringify!(preparing_a_lazy_list_resumes_its_length_without_reading_the_items),
            preparing_a_lazy_list_resumes_its_length_without_reading_the_items,
        ),
        (
            stringify!(a_typed_binding_mismatch_is_a_load_error_at_its_declaration),
            a_typed_binding_mismatch_is_a_load_error_at_its_declaration,
        ),
        (
            stringify!(a_typed_map_rejects_declared_fields_of_the_wrong_type_or_key),
            a_typed_map_rejects_declared_fields_of_the_wrong_type_or_key,
        ),
        (
            stringify!(constructing_distinct_and_error_values_checks_the_payload_and_seal),
            constructing_distinct_and_error_values_checks_the_payload_and_seal,
        ),
        (
            stringify!(a_host_can_call_a_callable_with_arguments_including_rest_arguments),
            a_host_can_call_a_callable_with_arguments_including_rest_arguments,
        ),
        (
            stringify!(a_method_read_from_an_object_keeps_its_receiver_when_called),
            a_method_read_from_an_object_keeps_its_receiver_when_called,
        ),
        (
            stringify!(a_deferred_method_keeps_its_receiver_offset_and_each_calls_own_scope),
            a_deferred_method_keeps_its_receiver_offset_and_each_calls_own_scope,
        ),
        (
            stringify!(a_call_only_callable_can_be_invoked_only_during_its_callback),
            a_call_only_callable_can_be_invoked_only_during_its_callback,
        ),
        (
            stringify!(the_vm_host_runs_escaping_bodies_and_forwards_their_values_and_failures),
            the_vm_host_runs_escaping_bodies_and_forwards_their_values_and_failures,
        ),
    ]);
}

#[test]
fn a_typed_argument_is_trusted_as_its_declaration_was_checked() {
    // Parts of a union of objects have no type a handle can carry, but
    // the declaration was checked against the binding when it loaded.
    let mut bindings = Bindings::new();
    bindings.function("test:count", |values: BTreeMap<String, Callable>| {
        values.len() as i64
    });
    let program = program(load(
        bindings,
        "extern fn count(values: { a: () -> Int } | { b: () -> Int; c: () -> Int }): Int\n\
        [count({ a = () => 1 }), count({ b = () => 1; c = () => 2 })]",
    ));
    let result = drive(program.test_request(Want::Complete(program.root())));
    assert_eq!(show(&result.unwrap()), "[1, 2]");
}

/// A host's own conversion, described with a public [`HostType`].
struct Port(u16);

impl FromGcsl for Port {
    const NEED: Need = Need::Look;
    fn accepts() -> gcsl2::HostType {
        gcsl2::HostType::Int
    }
    fn from_gcsl(handle: &gcsl2::Handle) -> Result<Self, Mismatch> {
        let n = i64::from_gcsl(handle)?;
        u16::try_from(n)
            .map(Port)
            .map_err(|_| Mismatch::new("expected a port number"))
    }
}

#[test]
fn a_binding_describes_its_types_for_the_loader_to_check() {
    // A conversion of the host's own, and a `Value` result, which is
    // checked when it is given rather than when the program loads.
    let mut bindings = Bindings::new();
    bindings.function("test:open", |port: Port| {
        Value::Int(i64::from(port.0).into())
    });
    let program = program(load(bindings, "extern fn open(port: Int): Int\nopen(8080)"));
    let result = drive(program.test_request(Want::Complete(program.root())));
    assert_eq!(show(&result.unwrap()), "8080");

    // A Rust data type bound to no extern type is named at load.
    struct Unbound;
    impl HostData for Unbound {
        fn identity(&self) -> Identity {
            Identity::from_bytes(b"unbound")
        }
        fn debug(&self) -> String {
            "unbound".into()
        }
    }
    let mut bindings = Bindings::new();
    bindings.function("test:take", |_: Arc<Unbound>| 0_i64);
    let loaded = load(bindings, "extern fn take(x: Any): Int\n0");
    assert!(loaded.program.is_none());
    assert!(
        loaded
            .diagnostics
            .iter()
            .flat_map(|d| &d.notes)
            .any(|note| note.contains("no extern type is bound") && note.contains("Unbound")),
        "{:?}",
        loaded.diagnostics
    );
}

/// `text`, with `take` bound to a function of an `i64`, and the outcome of
/// a request for its value.
fn taken(text: &str) -> (Loaded, Result<gcsl2::Handle, gcsl2::Failure>) {
    let mut bindings = Bindings::new();
    bindings.function("test:take", |n: i64| n);
    let loaded = load(bindings, text);
    let program = loaded.program.clone().expect("a checked program");
    let outcome = drive(program.test_request(Want::Look(program.root())));
    (loaded, outcome)
}

#[test]
fn an_argument_the_host_cannot_take_throws_where_the_declaration_allows() {
    // `2 ** 70` is an `Int`, as `n` is declared, but not an `i64`.
    let (_, outcome) = taken(
        "extern fn take(n: Int): Int throws Error::InvalidArgument\n\
        try take(2 ** 70) catch err { else => err.message() }",
    );
    assert_eq!(
        show(&outcome.unwrap()),
        "\"invalid argument n: expected a value representable as i64\""
    );
}

#[test]
fn an_argument_the_host_cannot_take_aborts_where_the_declaration_does_not_allow() {
    let (loaded, outcome) = taken("extern fn take(n: Int): Int\ntake(2 ** 70)");
    let failure = outcome.unwrap_err();
    assert!(failure.is_abort());
    insta::assert_snapshot!(gcsl2::diagnostics::render(
        &[(*failure.diagnostic).clone()],
        &loaded.sources,
        gcsl2::diagnostics::Color::Never,
    ));
}
