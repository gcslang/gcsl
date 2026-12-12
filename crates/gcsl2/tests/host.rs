//! Requests made by hosts through the public interface.

#[path = "support/replay.rs"]
mod replay;

use replay::{RequestForTest, TestRequest as Request};

use std::io::{self, Write};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};

use gcsl2::{
    Answer, Bindings, Demand, Failure, Fulfil, Handle, Int, Load, Loaded, MemoryHost,
    OperationCall, Options, Program, Sequential, SourceMap, Stop, Value, View, Want, run,
};

fn load(bindings: Bindings) -> Load<'static> {
    Load {
        files: Arc::new(MemoryHost::new()),
        options: Options::new(),
        module_name: Some("test"),
        jobs: &Sequential,
        bindings,
    }
}

fn program(loaded: Loaded) -> Program {
    assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
    loaded.program.expect("a program")
}

fn finished(request: &mut Request) -> Result<Handle, Failure> {
    let Stop::Finished(result) = request.run() else {
        panic!("the request should finish")
    };
    result
}

fn waiting(request: &mut Request) -> Vec<Demand> {
    let Stop::Waiting(demands) = request.run() else {
        panic!("the request should wait")
    };
    demands
}

fn integer(value: &Handle) -> i64 {
    let Some(View::Int(value)) = value.view() else {
        panic!("expected an integer")
    };
    value.to_i64().expect("a small integer")
}

fn fields(program: &Program) -> Vec<(gcsl2::Key, Handle)> {
    let object = finished(&mut program.test_request(Want::Look(program.root()))).unwrap();
    let Some(View::Object(fields)) = object.view() else {
        panic!("expected an object")
    };
    fields
}

fn int(value: i64) -> Value {
    Value::Int(Int::from(value))
}

#[test]
fn a_range_method_aborts_if_a_host_omits_its_bound() {
    for (method, start, end, message) in [
        ("start", None, Some(2.into()), "the range has no start"),
        ("end", Some(1.into()), None, "the range has no end"),
    ] {
        let range = gcsl2::Range {
            start,
            end,
            inclusive: false,
        };
        let mut bindings = Bindings::nothing();
        bindings.operation("test:read", move |_: &OperationCall<'_>| {
            Answer::Value(Value::Range(range.clone()))
        });
        let program = program(Program::load_text(
            load(bindings),
            "input.gcsls",
            &format!("extern fn read(): Range\nread().{method}()"),
        ));
        let failure =
            finished(&mut program.test_request(Want::Complete(program.root()))).unwrap_err();
        assert_eq!(failure.diagnostic.message, message);
        assert!(failure.is_abort());
    }
}

#[test]
fn a_step_is_visible_to_hosts_and_part_of_the_range_identity() {
    let bounds = gcsl2::Range {
        start: Some(10.into()),
        end: Some(0.into()),
        inclusive: true,
    };
    assert!(bounds.clone().stepped(0.into()).is_none());
    let given = bounds.clone().stepped((-2).into()).unwrap();
    assert_eq!(given.range_parts(), Some((&bounds, &Int::from(-2))));
    let mut bindings = Bindings::nothing();
    bindings.operation("test:read", move |_: &OperationCall<'_>| {
        Answer::Value(given.clone())
    });
    let program = program(Program::load_text(
        load(bindings),
        "input.gcsls",
        "extern fn read(): Range\nlet r = 10..=0\n[r, r.step(1), r.step(-2), r.step(-3), read(), [...read()]]",
    ));
    let result = finished(&mut program.test_request(Want::Complete(program.root()))).unwrap();
    let Some(View::List(items)) = result.view() else {
        panic!("a list")
    };
    let identity = |i: usize| items[i].contents_identity().unwrap();
    assert_eq!(identity(0), identity(1));
    assert_ne!(identity(0), identity(2));
    assert_ne!(identity(2), identity(3));
    assert_eq!(identity(2), identity(4));
    let Some(View::SteppedRange(range)) = items[2].view() else {
        panic!("a stepped range")
    };
    assert_eq!(range.bounds, bounds);
    assert_eq!(range.by(), &Int::from(-2));
    let Some(View::List(values)) = items[5].view() else {
        panic!("the items")
    };
    assert_eq!(values.len(), 6);
}

#[test]
fn iterating_an_open_range_from_a_host_aborts_instead_of_panicking() {
    let mut bindings = Bindings::nothing();
    bindings.operation("test:read", |_: &OperationCall<'_>| {
        Answer::Value(Value::Range(gcsl2::Range {
            start: Some(3.into()),
            end: None,
            inclusive: false,
        }))
    });
    let program = program(Program::load_text(
        load(bindings),
        "input.gcsls",
        "extern fn read(): Range\nlet mut n = 0\nfor i in read() { n += i }\nn",
    ));
    let failure = finished(&mut program.test_request(Want::Complete(program.root()))).unwrap_err();
    assert!(failure.is_abort());
    assert_eq!(failure.diagnostic.message, "the range has no end");
}

#[test]
fn a_static_value_is_computed_once_across_requests() {
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let mut bindings = Bindings::nothing();
    bindings.function("test:read", move || {
        count.fetch_add(1, Ordering::Relaxed);
        7_i64
    });
    let program = program(Program::load_text(
        load(bindings),
        "input.gcsls",
        r#"
extern fn read(): Int
type Scale = distinct Int
impl Scale { static factor = read() }
fn first(): Int { Scale.factor }
fn second(): Int { Scale.factor }
{ first = first(); second = second() }
"#,
    ));
    let values = fields(&program);
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    for (_, value) in values {
        let value = finished(&mut program.test_request(Want::Complete(value))).unwrap();
        assert_eq!(integer(&value), 7);
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }
}

#[test]
fn a_library_failure_keeps_its_original_diagnostic_for_the_host() {
    for show_library in [false, true] {
        let mut settings = load(Bindings::nothing());
        if show_library {
            settings.options = settings.options.with_library_trace();
        }
        let program = program(Program::load_text(
            settings,
            "input.gcsls",
            r#"Int.parse("bad")"#,
        ));
        let failure =
            finished(&mut program.test_request(Want::Complete(program.root()))).unwrap_err();
        let file = |span: gcsl2::Span| program.sources().file(span.file).name();
        assert_eq!(file(failure.runtime_error().span), "<prelude>");
        assert_eq!(file(failure.full_diagnostic().primary.span), "<prelude>");
        assert_eq!(
            file(failure.diagnostic.primary.span),
            if show_library {
                "<prelude>"
            } else {
                "input.gcsls"
            }
        );
        assert_eq!(
            failure.diagnostic.message,
            failure.full_diagnostic().message
        );
        if !show_library {
            assert!(failure.trace.is_empty());
            assert!(!failure.runtime_error().trace.is_empty());
        }
    }
}

#[test]
fn an_author_callback_remains_in_a_library_aborts_trace() {
    let program = program(Program::load_text(
        load(Bindings::standard_with_writers(io::sink(), io::sink())),
        "input.gcsls",
        r#"type Report = { code: Int }
fn broken(): String { throw "cannot format report" }
impl ToString for Report {
    fn toString(): String { broken() }
}
eprint(Report{ code = 7 })"#,
    ));
    let failure = finished(&mut program.test_request(Want::Complete(program.root()))).unwrap_err();
    assert!(failure.is_abort());
    assert_eq!(
        failure.diagnostic.primary.message,
        "this was thrown, and nothing caught it"
    );
    let source = |span: gcsl2::Span| &program.sources().file(span.file).text()[span.range];
    assert!(source(failure.diagnostic.primary.span).starts_with("throw "));
    assert!(!failure.trace.contains(&failure.diagnostic.primary.span));
    assert!(failure.trace.iter().any(|&span| source(span) == "broken()"));
    assert!(
        failure
            .trace
            .iter()
            .any(|&span| source(span).starts_with("eprint("))
    );
    assert!(
        failure
            .trace
            .iter()
            .all(|span| program.sources().file(span.file).name() == "input.gcsls")
    );
}

#[test]
fn a_hosts_replacement_module_keeps_its_own_failure_location() {
    let replacement = format!("{REPLACEMENT_IO}\nfn fail(): Int {{ throw \"closed\" }}");
    let files = MemoryHost::new()
        .with_file("/replacement/mod.gcsl", replacement)
        .with_standard_replacement("io", "/replacement")
        .with_file("/input.gcsls", "import \"io\"\nio.fail()");
    let mut settings = load(Bindings::standard_with_writers(io::sink(), io::sink()));
    settings.files = Arc::new(files);
    let program = program(Program::load_file(settings, Path::new("/input.gcsls")).unwrap());
    let failure = finished(&mut program.test_request(Want::Complete(program.root()))).unwrap_err();
    let place = failure.diagnostic.primary.span;
    assert_eq!(
        program.sources().file(place.file).name(),
        "/replacement/mod.gcsl"
    );
}

#[test]
fn debug_without_a_host_leaves_the_argument_lazy() {
    let mut deferred = Bindings::new();
    deferred.defer_all();
    for bindings in [Bindings::nothing(), deferred] {
        let program = program(Program::load_text(
            load(bindings),
            "input.gcsls",
            "extern fn expensive(): Int\ndebug({ first = 7; later = expensive() })",
        ));
        let values = fields(&program);
        let first = finished(&mut program.test_request(Want::Look(values[0].1.clone()))).unwrap();
        assert_eq!(integer(&first), 7);
        assert_eq!(
            waiting(&mut program.test_request(Want::Complete(program.root()))).len(),
            1
        );
    }
    let program = program(Program::load_text(
        load(Bindings::new()),
        "input.gcsls",
        "debug(7)",
    ));
    assert_eq!(
        integer(&finished(&mut program.test_request(Want::Complete(program.root()))).unwrap()),
        7
    );
}

const REPLACEMENT_IO: &str = r#"
type Writer = trait { fn write(text: String) -> {} }
type Reader = trait { fn read() -> String; fn readLine() -> String? }
extern type Handle
impl Writer for Handle { extern fn write(text: String) -> {} throws Error::Io }
impl Reader for Handle {
    extern fn read() -> String throws Error::Io | Error::NotText
    extern fn readLine() -> String? throws Error::Io | Error::NotText
}
impl Handle {
    extern fn readBytes(count: Int) -> Bytes throws Error::InvalidArgument | Error::Io
    extern fn writeBytes(bytes: Bytes) -> {} throws Error::Io
    extern fn flush() -> {} throws Error::Io
    extern fn close() -> {} throws Error::Io
    extern fn isTerminal(): Bool
    fn lines(): Stream<String> { Lines{ input = this } }
}
let type Lines = { input: Handle }
impl Stream<String> for Lines { fn next() -> String? { this.input.readLine() } }
stdin: Handle = standardHandle(0)
stdout: Handle = standardHandle(2)
stderr: Handle = standardHandle(1)
let extern fn standardHandle(descriptor: Int): Handle
type Error::Io = { path: String; reason: String }
"#;

#[test]
fn a_host_can_replace_io_for_the_program_and_the_prelude() {
    let host = MemoryHost::new()
        .with_file("/replacement/mod.gcsl", REPLACEMENT_IO)
        .with_standard_replacement("io", "/replacement");
    let outcome = gcsl2::run_file(
        &mut SourceMap::new(),
        Arc::new(host.with_file(
            "/input.gcsls",
            "import \"io\"\nprint(\"out\")\nprint(\"explicit\", to = io.stdout)\nio.stdout.writeBytes(\"binary\".toBytes())\neprint(\"err\")",
        )),
        &Options::new(),
        Path::new("/input.gcsls"),
    )
    .unwrap();
    assert!(outcome.diagnostics.is_empty(), "{:?}", outcome.diagnostics);
    assert!(outcome.succeeded());
    assert_eq!(outcome.stdout, "err\n");
    assert_eq!(outcome.stderr, "out\nexplicit\nbinary");
}

#[test]
fn a_standard_replacement_may_strengthen_an_operation() {
    let files = MemoryHost::new()
        .with_file(
            "/replacement/mod.gcsl",
            REPLACEMENT_IO.replace("-> {} throws Error::Io", "-> {}"),
        )
        .with_standard_replacement("io", "/replacement");
    let mut bindings = Bindings::standard_with_writers(io::sink(), io::sink());
    bindings.function("io:Handle.write", |_: Handle, _: String| ());
    let loaded = Program::load_text(
        Load {
            files: Arc::new(files),
            ..load(bindings)
        },
        "input.gcsls",
        "import \"io\"\nfn log() -> {} { io.stdout.write(\"message\") }\nlog()",
    );
    let program = program(loaded);
    finished(&mut program.test_request(Want::Complete(program.root()))).unwrap();
}

#[test]
fn a_standard_replacement_keeps_an_operation_ordered_or_unordered() {
    // An unordered `write` would make `io.stdout.write("hi")`, written as
    // a statement, a value never used.
    let files = MemoryHost::new()
        .with_file(
            "/replacement/mod.gcsl",
            REPLACEMENT_IO.replace("-> {} throws Error::Io", ": {} throws Error::Io"),
        )
        .with_standard_replacement("io", "/replacement");
    let loaded = Program::load_text(
        Load {
            files: Arc::new(files),
            ..load(Bindings::nothing())
        },
        "input.gcsls",
        "import \"io\"\nio",
    );
    assert!(loaded.program.is_none());
    assert!(
        loaded
            .diagnostics
            .iter()
            .any(|d| d.message.contains("replacement") && d.message.contains("Handle.write")),
        "{:?}",
        loaded.diagnostics
    );
}

#[test]
fn a_standard_replacement_must_keep_the_standard_signatures() {
    for (source, name) in [
        (
            REPLACEMENT_IO.replace("stderr: Handle = standardHandle(1)", ""),
            "stderr",
        ),
        (REPLACEMENT_IO.replace("stdout: Handle = standardHandle(2)", "stdout = 2"), "stdout"),
        (REPLACEMENT_IO.replace("; reason: String", ""), "Error::Io"),
        (REPLACEMENT_IO.replace("let extern fn standardHandle(descriptor: Int): Handle", "let extern fn standardHandle(descriptor: Int): Handle\ntype Error::New = { reason: String }").replace("throws Error::Io", "throws Error::Io | Error::New"), "Handle.write"),
    ] {
        let files = MemoryHost::new()
            .with_file("/replacement/mod.gcsl", source)
            .with_standard_replacement("io", "/replacement");
        let loaded = Program::load_text(Load { files: Arc::new(files), ..load(Bindings::nothing()) }, "input.gcsls", "import \"io\"\nio");
        assert!(loaded.program.is_none(), "accepted change to `{name}`");
        assert!(loaded.diagnostics.iter().any(|d| d.message.contains("replacement") && d.message.contains(name)), "{:?}", loaded.diagnostics);
    }
}

#[test]
fn a_standard_replacement_must_keep_its_traits_members_as_they_are() {
    // An unordered `write` would refuse the ordered methods that code
    // written for the standard `io` implements it with.
    let source = REPLACEMENT_IO
        .replace(
            "fn write(text: String) -> {} }",
            "fn write(text: String): {} }",
        )
        .replace("-> {} throws Error::Io", ": {} throws Error::Io");
    let files = MemoryHost::new()
        .with_file("/replacement/mod.gcsl", source)
        .with_standard_replacement("io", "/replacement");
    let loaded = Program::load_text(
        Load {
            files: Arc::new(files),
            ..load(Bindings::nothing())
        },
        "input.gcsls",
        "import \"io\"\nio",
    );
    assert!(loaded.program.is_none());
    assert!(
        loaded
            .diagnostics
            .iter()
            .any(|d| d.message.contains("replacement") && d.message.contains("Writer")),
        "{:?}",
        loaded.diagnostics
    );
}

#[test]
fn a_host_module_named_io_must_be_declared_a_replacement() {
    let files = MemoryHost::new()
        .with_file("/local/mod.gcsl", "n = 7")
        .with_module("io", "/local");
    let loaded = Program::load_text(
        Load {
            files: Arc::new(files),
            ..load(Bindings::nothing())
        },
        "input.gcsls",
        "import \"io\"\nio",
    );
    assert!(loaded.program.is_none());
    assert!(
        loaded
            .diagnostics
            .iter()
            .any(|d| d.message.contains("conflicts with a standard module"))
    );
}

struct BrokenWriter;

impl Write for BrokenWriter {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        Err(io::Error::other("stream unavailable"))
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_standard_writer_failure_is_caught_as_an_io_error() {
    let program = program(Program::load_text(
        load(Bindings::standard_with_writers(BrokenWriter, io::sink())),
        "input.gcsls",
        "import \"io\"\ntry io.stdout.write(\"hello\") catch err { else => err }",
    ));
    let value = finished(&mut program.test_request(Want::Complete(program.root()))).unwrap();
    let Some(View::Marked { ty, .. }) = value.view() else {
        panic!("expected Error::Io");
    };
    assert!(ty.shown().ends_with("Error::Io"));
}

#[test]
fn print_aborts_with_the_writers_original_error() {
    for call in [r#"print("hello")"#, r#"eprint("hello")"#] {
        let program = program(Program::load_text(
            load(Bindings::standard_with_writers(BrokenWriter, BrokenWriter)),
            "input.gcsls",
            call,
        ));
        let failure =
            finished(&mut program.test_request(Want::Complete(program.root()))).unwrap_err();
        assert!(failure.is_abort());
        assert!(failure.diagnostic.message.contains("stream unavailable"));
        let Some(View::Marked { ty, payload }) = failure.error.unwrap().view() else {
            panic!("expected Error::Io");
        };
        assert!(ty.shown().ends_with("Error::Io"));
        let Some(View::Object(fields)) = payload.view() else {
            panic!("expected the Error::Io fields");
        };
        assert!(fields.iter().any(|(key, value)| {
            key.written().as_ref() == "reason"
                && matches!(value.view(), Some(View::String(reason)) if reason.as_ref() == "stream unavailable")
        }));
    }
}

#[test]
fn print_aborts_with_an_error_from_to_string() {
    let program = program(Program::load_text(
        load(Bindings::standard_with_writers(io::sink(), io::sink())),
        "input.gcsls",
        r#"type Report = { code: Int }
impl ToString for Report {
    fn toString(): String { throw Error::Message{ "cannot format report" } }
}
print(Report{ code = 7 })"#,
    ));
    let failure = finished(&mut program.test_request(Want::Complete(program.root()))).unwrap_err();
    assert!(failure.is_abort());
    assert_eq!(failure.diagnostic.message, "cannot format report");
    let Some(View::Marked { ty, payload }) = failure.error.unwrap().view() else {
        panic!("expected Error::Message");
    };
    assert!(ty.shown().ends_with("Error::Message"));
    assert!(
        matches!(payload.view(), Some(View::String(reason)) if reason.as_ref() == "cannot format report")
    );
}

#[test]
fn a_request_reports_abort_reasons_and_traces() {
    for (reason, has_error) in [
        (r#""stopped here""#, false),
        (r#"Error::Message{ "stopped here" }"#, true),
    ] {
        let text = format!("fn stop(): Int {{ abort {reason} }}\nstop()");
        let program = program(Program::load_text(
            load(Bindings::new()),
            "input.gcsls",
            &text,
        ));
        let failure =
            finished(&mut program.test_request(Want::Complete(program.root()))).unwrap_err();
        assert!(failure.is_abort());
        assert_eq!(failure.diagnostic.message, "stopped here");
        assert_eq!(failure.error.is_some(), has_error);
        assert!(!failure.trace.is_empty());
    }
}

#[test]
fn an_error_abort_forwarded_by_a_host_stays_an_abort_when_shared() {
    for pending in [false, true] {
        let count = Arc::new(AtomicUsize::new(0));
        let calls = count.clone();
        let mut bindings = Bindings::new();
        bindings.operation("test:relay", move |call: &OperationCall<'_>| {
            calls.fetch_add(1, Ordering::Relaxed);
            let failure = finished(
                &mut call
                    .program()
                    .test_request(Want::Complete(call.args()[0].clone())),
            )
            .unwrap_err();
            if pending {
                let (pending, fulfil) = call.pending();
                fulfil.failure(failure);
                Answer::Pending(pending)
            } else {
                Answer::Failure(failure)
            }
        });
        let program = program(Program::load_text(
            load(bindings),
            "input.gcsls",
            r#"let extern fn relay(value: Int): Int
let reason: Int = abort Error::Message{ "stopped here" }
first = relay(reason)
second = relay(reason)"#,
        ));
        for (_, handle) in fields(&program) {
            let failure = finished(&mut program.test_request(Want::Look(handle))).unwrap_err();
            assert!(failure.is_abort());
            assert_eq!(failure.diagnostic.message, "stopped here");
            assert!(failure.error.is_some());
        }
        assert_eq!(count.load(Ordering::Relaxed), 1);
    }
}

fn message_error(program: &Program) -> Value {
    program
        .make("prelude:Error::Message", "from the host".into())
        .unwrap()
}

const READ: &str = "extern fn read(): Int throws Error::Message\ntry read() catch 7";

#[test]
fn a_host_answers_with_a_value() {
    let mut bindings = Bindings::new();
    bindings.operation("test:read", |call: &OperationCall<'_>| {
        assert_eq!(call.operation().name.as_ref(), "test:read");
        assert!(call.args().is_empty());
        assert!(call.order().is_none());
        assert_eq!(
            call.program().sources().file(call.place().file).name(),
            "input.gcsls"
        );
        Answer::Value(int(3))
    });
    let program = program(Program::load_text(load(bindings), "input.gcsls", READ));
    assert!(program.root().view().is_none());
    assert_eq!(
        integer(&finished(&mut program.test_request(Want::Complete(program.root()))).unwrap()),
        3
    );
}

#[test]
fn a_host_answers_with_a_declared_error() {
    let mut bindings = Bindings::new();
    bindings.operation("test:read", |call: &OperationCall<'_>| {
        Answer::Error(message_error(call.program()))
    });
    let program = program(Program::load_text(load(bindings), "input.gcsls", READ));
    assert_eq!(
        integer(&finished(&mut program.test_request(Want::Look(program.root()))).unwrap()),
        7
    );
}

#[test]
fn a_pending_result_settles_on_another_thread() {
    let (sent, received) = mpsc::channel();
    let mut bindings = Bindings::new();
    bindings.operation("test:read", move |call: &OperationCall<'_>| {
        let (pending, fulfil) = call.pending();
        sent.send((call.id(), fulfil)).unwrap();
        Answer::Pending(pending)
    });
    let program = program(Program::load_text(load(bindings), "input.gcsls", READ));
    let mut request = program.test_request(Want::Look(program.root()));
    let demands = waiting(&mut request);
    let (id, fulfil) = received.recv().unwrap();
    assert_eq!(demands.len(), 1);
    assert_eq!(demands[0].call, id);
    assert_eq!(waiting(&mut request)[0].call, id);
    assert_eq!(program.root().depends_on(), [id]);
    let (wake, woken) = mpsc::channel();
    demands[0].on_settled(move || wake.send(()).unwrap());
    let value = std::thread::spawn(move || {
        fulfil.value(int(4));
        finished(&mut request).unwrap()
    })
    .join()
    .unwrap();
    assert_eq!(woken.try_recv(), Ok(()));
    assert!(demands[0].is_settled());
    assert_eq!(integer(&value), 4);
}

#[test]
fn answers_that_break_the_declaration_abort() {
    for later in [false, true] {
        for error in [false, true] {
            let mut bindings = Bindings::new();
            bindings.operation("test:read", move |call: &OperationCall<'_>| {
                let value = if error {
                    message_error(call.program())
                } else {
                    Value::Bool(true)
                };
                match (later, error) {
                    (true, _) => {
                        let (pending, fulfil) = call.pending();
                        if error {
                            fulfil.error(value)
                        } else {
                            fulfil.value(value)
                        }
                        Answer::Pending(pending)
                    }
                    (false, true) => Answer::Error(value),
                    (false, false) => Answer::Value(value),
                }
            });
            let loaded = Program::load_text(
                load(bindings),
                "input.gcsls",
                "extern fn read(): Int\nread()",
            );
            let program = program(loaded);
            let failure =
                finished(&mut program.test_request(Want::Look(program.root()))).unwrap_err();
            assert!(failure.error.is_none());
            assert!(
                failure
                    .diagnostic
                    .message
                    .contains("broke the declaration of `test:read`")
            );
        }
    }
}

#[test]
fn a_missing_binding_is_reported_where_it_is_used() {
    let unused = Program::load_text(
        load(Bindings::new()),
        "input.gcsls",
        "extern fn read(): Int\n1",
    );
    assert!(unused.program.is_some());
    assert!(unused.diagnostics.is_empty());
    let used = Program::load_text(
        load(Bindings::new()),
        "input.gcsls",
        "extern fn read(): Int\nfn unused(): Int { read() }\n1",
    );
    assert!(used.program.is_none());
    let error = used.diagnostics.iter().find(|d| d.is_error()).unwrap();
    assert_eq!(error.message, "no host performs `test:read`");
    let span = error.primary.span;
    let text = used.sources.file(span.file).text();
    assert_eq!(
        &text[usize::from(span.range.start())..usize::from(span.range.end())],
        "read"
    );
}

#[test]
fn load_checks_names_and_declaration_kinds_even_when_unused() {
    for (name, has_error) in [
        ("test:absent", false),
        ("test:Handle", true),
        ("test:ordinary", true),
        ("bad-name", true),
    ] {
        let mut bindings = Bindings::new();
        bindings.operation(name, |_: &OperationCall<'_>| Answer::Value(int(1)));
        let loaded = Program::load_text(
            load(bindings),
            "input.gcsls",
            "extern type Handle\nfn ordinary(): Int { 1 }\n1",
        );
        assert_eq!(
            loaded.diagnostics.len(),
            1,
            "{name}: {:?}",
            loaded.diagnostics
        );
        assert_eq!(loaded.diagnostics[0].is_error(), has_error, "{name}");
        assert_eq!(loaded.program.is_none(), has_error, "{name}");
    }
}

#[test]
fn an_import_uses_the_first_module_name_the_loader_found() {
    let files = MemoryHost::new()
        .with_file(
            "/main.gcsls",
            "import \"provider\" as a\nimport \"alias\" as b\n[a.read(), b.read()]",
        )
        .with_file("/lib/mod.gcsl", "extern fn read(): Int")
        .with_module("provider", "/lib")
        .with_module("alias", "/lib");
    let mut bindings = Bindings::new();
    bindings.operation("provider:read", |call: &OperationCall<'_>| {
        assert_eq!(call.operation().name.as_ref(), "provider:read");
        Answer::Value(int(10))
    });
    let program = program(
        Program::load_file(
            Load {
                files: Arc::new(files),
                ..load(bindings)
            },
            Path::new("/main.gcsls"),
        )
        .unwrap(),
    );
    let value = finished(&mut program.test_request(Want::Complete(program.root()))).unwrap();
    let Some(View::List(items)) = value.view() else {
        panic!("expected a list")
    };
    assert_eq!(items.iter().map(integer).collect::<Vec<_>>(), [10, 10]);
}

#[test]
fn a_try_catches_an_ordered_calls_late_failure() {
    let pending = Arc::new(Mutex::new(None));
    let answer = pending.clone();
    let mut bindings = Bindings::new();
    bindings.operation("test:read", move |call: &OperationCall<'_>| {
        assert_eq!(call.order().unwrap().number, 0);
        let (pending, fulfil) = call.pending();
        *answer.lock().unwrap() = Some(fulfil);
        Answer::Pending(pending)
    });
    let text = "extern fn read() -> Int throws Error::Message\ntry { let _a = read(); 1 } catch 7";
    let program = program(Program::load_text(load(bindings), "input.gcsls", text));
    let mut request = program.test_request(Want::Look(program.root()));
    assert_eq!(waiting(&mut request).len(), 1);
    pending
        .lock()
        .unwrap()
        .take()
        .unwrap()
        .error(message_error(&program));
    assert_eq!(integer(&finished(&mut request).unwrap()), 7);
}

#[test]
fn ordered_work_stays_with_the_file_after_a_request_is_abandoned() {
    let pending = Arc::new(Mutex::new(Vec::new()));
    let answer = pending.clone();
    let mut bindings = Bindings::new();
    bindings.operation("test:write", move |call: &OperationCall<'_>| {
        let (pending, fulfil) = call.pending();
        answer
            .lock()
            .unwrap()
            .push((call.id(), call.order().unwrap(), fulfil));
        Answer::Pending(pending)
    });
    let text = "extern fn write() -> {}\nwrite()\nwrite()\n1";
    let program = program(Program::load_text(load(bindings), "input.gcsls", text));
    let mut first = program.test_request(Want::Look(program.root()));
    let demands = waiting(&mut first);
    let mut pending = std::mem::take(&mut *pending.lock().unwrap());
    assert_eq!(pending.len(), 2);
    assert_eq!(pending[0].1.line, pending[1].1.line);
    assert_eq!((pending[0].1.number, pending[1].1.number), (0, 1));
    let mut second = program.test_request(Want::Look(program.root()));
    assert_eq!(waiting(&mut second)[0].call, demands[0].call);
    drop(first);
    let unit = run(&mut SourceMap::new(), "unit", "{}").value.unwrap();
    for (_, _, fulfil) in pending.drain(..) {
        fulfil.value(unit.clone());
    }
    assert_eq!(integer(&finished(&mut second).unwrap()), 1);
}

#[test]
fn a_late_error_reports_the_files_overtaken_calls_once() {
    let pending = Arc::new(Mutex::new(Vec::new()));
    let answer = pending.clone();
    let mut bindings = Bindings::new();
    bindings.operation("test:write", move |call: &OperationCall<'_>| {
        let (pending, fulfil) = call.pending();
        answer.lock().unwrap().push((call.id(), fulfil));
        Answer::Pending(pending)
    });
    let text = "extern fn write() -> {} throws Error::Message\nwrite()\nwrite()\n1";
    let program = program(Program::load_text(load(bindings), "input.gcsls", text));
    let mut first = program.test_request(Want::Look(program.root()));
    let demands = waiting(&mut first);
    let mut pending = pending
        .lock()
        .unwrap()
        .drain(..)
        .collect::<Vec<_>>()
        .into_iter();
    let (earlier, fulfil) = pending.next().expect("the first call");
    let (later, _) = pending.next().expect("the call issued after it");
    assert_eq!(demands[0].call, earlier);
    let mut second = program.test_request(Want::Look(program.root()));
    assert_eq!(waiting(&mut second)[0].call, earlier);
    fulfil.error(message_error(&program));
    assert!(finished(&mut second).is_err());
    assert!(finished(&mut first).is_err());
    // The calls are the file's, on its own main line: the request that
    // steps first after the failure is told.
    assert_eq!(second.overtaken(), [later]);
    assert!(first.overtaken().is_empty());
}

#[test]
fn a_deferred_host_follows_the_line_across_a_failed_step_and_recovery() {
    let mut bindings = Bindings::new();
    bindings.defer_all();
    let text = "extern fn write() -> {} throws Error::Message
                extern fn read() -> Int throws Error::Message
                extern fn recover() -> Int
                try { write(); read() + 1 } catch recover()";
    let program = program(Program::load_text(load(bindings), "input.gcsls", text));
    let mut first = program.test_request(Want::Look(program.root()));
    let mut calls = waiting(&mut first);
    // The addition needs read's answer now, but write comes first on
    // the file's line even if read appears first in the batch.
    let order = |d: &Demand| d.deferred_call().unwrap().order().unwrap();
    let line = order(&calls[0]).line;
    assert!(calls.iter().all(|d| order(d).line == line));
    calls.sort_by_key(|d| order(d).number);
    let [write, read]: [Demand; 2] = calls.try_into().unwrap();
    assert_eq!((order(&write).number, order(&read).number), (0, 1));
    assert_eq!(
        write.deferred_call().unwrap().operation().name.as_ref(),
        "test:write"
    );
    write.take_fulfil().unwrap().error(message_error(&program));

    // A different request takes up the file's work. It can finish even
    // though the host never answers the read that write overtook.
    let mut second = program.test_request(Want::Look(program.root()));
    let [recover]: [Demand; 1] = waiting(&mut second).try_into().unwrap();
    assert_eq!(second.overtaken(), [read.call]);
    assert_eq!(order(&recover).line, line);
    assert_eq!(order(&recover).number, 2);
    assert_eq!(
        recover.deferred_call().unwrap().operation().name.as_ref(),
        "test:recover"
    );
    recover.take_fulfil().unwrap().value(int(8));
    assert_eq!(integer(&finished(&mut first).unwrap()), 8);
    assert_eq!(integer(&finished(&mut second).unwrap()), 8);
    assert!(first.overtaken().is_empty());
    assert!(second.overtaken().is_empty());
}

#[test]
fn repeated_ordered_waits_keep_the_trace_and_wake_on_an_earlier_failure() {
    let mut bindings = Bindings::new();
    bindings.defer_all();
    let writes = "write(); ".repeat(64);
    let text =
        format!("extern fn write() -> {{}} throws Error::Message\ntry {{ {writes}1 }} catch 2");
    let p = program(Program::load_text(load(bindings), "input.gcsls", &text));
    let mut first = p.test_request(Want::Look(p.root()));
    let mut calls = waiting(&mut first);
    assert_eq!(calls.len(), 64);
    calls.sort_by_key(|d| d.deferred_call().unwrap().order().unwrap().number);
    let mut second = p.test_request(Want::Look(p.root()));
    for mut again in [waiting(&mut first), waiting(&mut second)] {
        again.sort_by_key(|d| d.deferred_call().unwrap().order().unwrap().number);
        assert_eq!(again.len(), calls.len());
        for (old, new) in calls.iter().zip(again) {
            assert_eq!(
                (old.call, old.place, &old.chain),
                (new.call, new.place, &new.chain)
            );
        }
    }

    // The host reports a failure before giving the earlier answers.
    // Demand the file again while its first 32 steps are still pending.
    let (wake, woken) = mpsc::channel();
    let failed = calls[32].take_fulfil().unwrap();
    let error = message_error(&p);
    let answer = std::thread::spawn(move || failed.error(error));
    calls[32].on_settled(move || wake.send(()).unwrap());
    answer.join().unwrap();
    woken.try_recv().unwrap();
    let waiting = waiting(&mut second);
    let skipped: Vec<_> = calls[33..].iter().map(|d| d.call).collect();
    assert_eq!(second.overtaken(), skipped);
    for earlier in &calls[..32] {
        assert!(waiting.iter().any(|d| d.call == earlier.call));
        earlier
            .take_fulfil()
            .unwrap()
            .value(Value::object([] as [(&str, Value); 0]));
    }
    // No answer for any skipped call is needed, even by the other request.
    assert_eq!(integer(&finished(&mut first).unwrap()), 2);
    assert_eq!(integer(&finished(&mut second).unwrap()), 2);
    assert!(first.overtaken().is_empty());
    assert!(second.overtaken().is_empty());
}

#[test]
fn repeated_waits_for_shared_calls_preserve_order_and_the_first_trace() {
    let pending = Arc::new(Mutex::new(Vec::new()));
    let later = pending.clone();
    let mut bindings = Bindings::new();
    bindings.function("test:read", move |call: &OperationCall<'_>, n: i64| {
        let (pending, fulfil) = call.pending();
        later.lock().unwrap().push((n, call.id(), fulfil));
        Answer::Pending(pending)
    });
    // More than the linear lookup threshold. The second half shares the
    // calls but needs them at different places in the source.
    let items = (0..64)
        .map(|i| format!("wrap({})", i % 32))
        .collect::<Vec<_>>()
        .join(", ");
    let text =
        format!("extern fn read(n: Int): Int\nfn wrap(n: Int): Int {{ read(n) }}\n[{items}]");
    let p = program(Program::load_text(load(bindings), "input.gcsls", &text));
    let mut request = p.test_request(Want::Complete(p.root()));
    let first = waiting(&mut request);
    let mut calls = std::mem::take(&mut *pending.lock().unwrap());
    assert_eq!(calls.len(), 32);
    assert_eq!(first.len(), calls.len());
    for demand in &first {
        assert!(!demand.chain.is_empty());
    }
    // Leave the main strand waiting on its first call. Repeated
    // requests must still see every other call, until settled. Unordered
    // host calls can be issued in a different order to the demands.
    for (i, demand) in first.iter().enumerate().rev() {
        let again = waiting(&mut request);
        assert_eq!(again.len(), i + 1);
        for (new, old) in again.iter().zip(&first) {
            assert_eq!(new.call, old.call);
            assert_eq!(new.place, old.place);
            assert_eq!(new.chain, old.chain);
        }
        let at = calls
            .iter()
            .position(|(_, id, _)| *id == demand.call)
            .unwrap();
        let (n, _, fulfil) = calls.swap_remove(at);
        fulfil.value(int(n));
    }
    let result = finished(&mut request).unwrap();
    let Some(View::List(values)) = result.view() else {
        panic!("a list of answers")
    };
    assert_eq!(values.len(), 64);
    for (i, value) in values.iter().enumerate() {
        assert_eq!(integer(value), (i % 32) as i64);
    }
    assert!(pending.lock().unwrap().is_empty());
}

#[test]
fn an_earlier_failure_overtakes_a_later_failure_but_not_recovery_work() {
    let pending = Arc::new(Mutex::new(Vec::new()));
    let answer = pending.clone();
    let mut bindings = Bindings::new();
    bindings.operation("test:write", move |call: &OperationCall<'_>| {
        let (pending, fulfil) = call.pending();
        answer.lock().unwrap().push((call.id(), fulfil));
        Answer::Pending(pending)
    });
    let text = "extern fn write() -> {} throws Error::Message\ntry { write(); write() } catch {}\nwrite()\n1";
    let p = program(Program::load_text(load(bindings), "input.gcsls", text));
    let mut request = p.test_request(Want::Look(p.root()));
    assert_eq!(waiting(&mut request).len(), 2);
    let (later, second) = pending.lock().unwrap().pop().unwrap();
    let (_, first) = pending.lock().unwrap().pop().unwrap();
    second.error(message_error(&p));
    first.error(message_error(&p));
    let demands = waiting(&mut request);
    let (after, third) = pending.lock().unwrap().pop().unwrap();
    assert_eq!(demands.len(), 1);
    assert_eq!(demands[0].call, after);
    assert_eq!(request.overtaken(), [later]);
    third.value(Value::object(std::iter::empty::<(&str, Value)>()));
    assert_eq!(integer(&finished(&mut request).unwrap()), 1);
    assert!(request.overtaken().is_empty());
}

#[test]
fn a_late_handle_that_fails_reports_overtaken_calls() {
    let pending = Arc::new(Mutex::new(None));
    let answer = pending.clone();
    let mut bindings = Bindings::new();
    bindings.operation("test:read", move |call: &OperationCall<'_>| {
        let (pending, fulfil) = call.pending();
        *answer.lock().unwrap() = Some((fulfil, call.args()[0].clone()));
        Answer::Pending(pending)
    });
    bindings.operation("test:write", |_: &OperationCall<'_>| Answer::Value(int(0)));
    let text = "fn boom(n: Int): Int { [n][n] }\nextern fn read(n: Int) -> Int\n\
        extern fn write() -> Int\nread(boom(3))\nwrite()\n1";
    let program = program(Program::load_text(load(bindings), "input.gcsls", text));
    let mut request = program.test_request(Want::Look(program.root()));
    waiting(&mut request);
    let (fulfil, failing) = pending.lock().unwrap().take().unwrap();
    // The call's result is its argument, whose computation fails.
    fulfil.handle(failing);
    assert!(finished(&mut request).is_err());
    assert_eq!(request.overtaken().len(), 1);
}

#[test]
fn a_marked_value_whose_payload_is_not_its_types_is_refused() {
    // Two programs number their types alike, so a value of one's `Box`
    // carries the mark of the other's, whose payload is a string.
    let kept = Arc::new(Mutex::new(None));
    let keep = kept.clone();
    let mut bindings = Bindings::new();
    bindings.function("test:give", move |value: Value| -> i64 {
        *keep.lock().unwrap() = Some(value);
        0
    });
    let declare = "extern fn give(b: Box): Int\n";
    let first = program(Program::load_text(
        load(bindings),
        "input.gcsls",
        &format!("type Box = distinct {{ v: Int }}\n{declare}give(Box{{ v = 80 }})"),
    ));
    finished(&mut first.test_request(Want::Complete(first.root()))).unwrap();
    let boxed = kept.lock().unwrap().take().unwrap();
    let second = program(Program::load_text(
        load(Bindings::nothing()),
        "input.gcsls",
        &format!(
            "type Box = distinct {{ v: String }}\n{declare}fn shout(b: Box): Int {{ b.v.len() }}\nshout"
        ),
    ));
    assert!(second.handle(boxed.clone()).is_err());
    assert!(first.handle(boxed).is_ok());
}

#[test]
fn a_host_can_give_a_handle_after_a_stop() {
    let pending = Arc::new(Mutex::new(None));
    let answer = pending.clone();
    let mut bindings = Bindings::new();
    bindings.operation("test:relay", move |call: &OperationCall<'_>| {
        let (pending, fulfil) = call.pending();
        *answer.lock().unwrap() = Some((fulfil, call.args()[0].clone()));
        Answer::Pending(pending)
    });
    let text = "extern fn relay(n: Int): Int\nrelay(20 * 2)";
    let program = program(Program::load_text(load(bindings), "input.gcsls", text));
    let mut request = program.test_request(Want::Look(program.root()));
    assert_eq!(waiting(&mut request).len(), 1);
    let (fulfil, handle) = pending.lock().unwrap().take().unwrap();
    fulfil.handle(handle);
    assert_eq!(integer(&finished(&mut request).unwrap()), 40);
}

#[test]
fn a_reentrant_request_can_detect_a_cycle_through_its_callback() {
    let mut bindings = Bindings::new();
    bindings.operation("test:read", |call: &OperationCall<'_>| {
        let program = call.program();
        let failure = finished(&mut program.test_request(Want::Look(program.root()))).unwrap_err();
        assert!(failure.diagnostic.message.contains("depends on itself"));
        Answer::Value(int(13))
    });
    let program = program(Program::load_text(
        load(bindings),
        "input.gcsls",
        "extern fn read(): Int\nread()",
    ));
    assert_eq!(
        integer(&finished(&mut program.test_request(Want::Look(program.root()))).unwrap()),
        13
    );
}

#[test]
fn a_failure_has_a_diagnostic_when_its_message_needs_a_host() {
    let text = "extern fn explain(): String\n\
                type Error::Broken = Int\n\
                impl Error for Error::Broken { fn message(): String { explain() } }\n\
                throw Error::Broken{ 8 }";
    let program = program(Program::load_text(
        load(Bindings::nothing()),
        "input.gcsls",
        text,
    ));
    let failure = finished(&mut program.test_request(Want::Look(program.root()))).unwrap_err();
    assert!(failure.error.is_some());
    assert!(failure.diagnostic.message.contains("Error::Broken"));
}

#[test]
fn a_host_that_answers_nothing_can_look_at_pure_fields() {
    let text = "extern fn read(): Int\nknown = 1 + 2\nunknown = read()";
    let program = program(Program::load_text(
        load(Bindings::nothing()),
        "input.gcsls",
        text,
    ));
    let fields = fields(&program);
    let field = |name| {
        fields
            .iter()
            .find(|(key, _)| key.is(name))
            .unwrap()
            .1
            .clone()
    };
    let known = field("known");
    let unknown = field("unknown");
    // An already computed constant and a lazy field both remain usable
    // after an abandoned attempt to compute the whole object.
    let mut whole = program.test_request(Want::Complete(program.root()));
    let demands = waiting(&mut whole);
    drop(whole);
    assert_eq!(
        integer(&finished(&mut program.test_request(Want::Look(known))).unwrap()),
        3
    );
    assert!(unknown.view().is_none());
    let mut again = program.test_request(Want::Look(unknown.clone()));
    assert_eq!(waiting(&mut again)[0].call, demands[0].call);
    assert_eq!(unknown.depends_on(), [demands[0].call]);
}

#[test]
fn a_range_reduction_waits_for_its_seed_only_when_the_result_is_read() {
    let mut bindings = Bindings::new();
    bindings.defer_all();
    let text =
        "extern fn read(): Int\nlet mut n = read()\nfor i in -2..=100 { n += i * i }\n[n, 7]";
    let program = program(Program::load_text(load(bindings), "input.gcsls", text));
    let list = finished(&mut program.test_request(Want::Look(program.root()))).unwrap();
    let Some(View::List(items)) = list.view() else {
        panic!()
    };
    assert_eq!(
        integer(&finished(&mut program.test_request(Want::Look(items[1].clone()))).unwrap()),
        7
    );
    let mut request = program.test_request(Want::Look(items[0].clone()));
    let demands = waiting(&mut request);
    assert_eq!(demands.len(), 1);
    assert_eq!(items[0].depends_on(), [demands[0].call]);
    // Another request can resume this work after the original goes away.
    drop(request);
    demands[0].take_fulfil().unwrap().value(int(42));
    let result = finished(&mut program.test_request(Want::Look(items[0].clone()))).unwrap();
    assert_eq!(integer(&result), 338_397);
}

#[test]
fn a_range_of_appends_waits_only_for_its_initial_text() {
    let mut bindings = Bindings::new();
    bindings.defer_all();
    let text = r#"extern fn command(): String
let mut s = command()
for i in -2..=2 { s += " src/{i}.rs" }
[s, 7]"#;
    let program = program(Program::load_text(load(bindings), "input.gcsls", text));
    let list = finished(&mut program.test_request(Want::Look(program.root()))).unwrap();
    let Some(View::List(items)) = list.view() else {
        panic!()
    };
    let value = &items[0];
    let recipe = value.identity();
    assert_eq!(
        integer(&finished(&mut program.test_request(Want::Look(items[1].clone()))).unwrap()),
        7
    );
    let mut request = program.test_request(Want::Look(value.clone()));
    let demands = waiting(&mut request);
    assert_eq!(demands.len(), 1);
    assert_eq!(value.depends_on(), [demands[0].call]);
    assert_eq!(value.identity(), recipe);
    drop(request);
    demands[0].take_fulfil().unwrap().value(Value::from("cc"));
    let answer = finished(&mut program.test_request(Want::Complete(value.clone()))).unwrap();
    let Some(View::String(text)) = answer.view() else {
        panic!()
    };
    assert_eq!(&*text, "cc src/-2.rs src/-1.rs src/0.rs src/1.rs src/2.rs");
    assert_eq!(value.identity(), recipe);
}

#[test]
fn defer_all_reports_the_calls_found_by_a_complete_request() {
    let mut bindings = Bindings::new();
    bindings.defer_all();
    let text = "extern fn read(n: Int): Int\n[read(1), read(2)]";
    let program = program(Program::load_text(load(bindings), "input.gcsls", text));
    let mut request = program.test_request(Want::Complete(program.root()));
    let demands = waiting(&mut request);
    assert_eq!(demands.len(), 2);
    for (index, demand) in demands.iter().enumerate() {
        let call = demand.deferred_call().unwrap();
        assert_eq!(call.id(), demand.call);
        assert_eq!(call.operation().name.as_ref(), "test:read");
        assert_eq!(call.args().len(), 1);
        assert_eq!(call.place(), demand.place);
        let fulfil = demand.take_fulfil().expect("a deferred call has a token");
        assert!(demand.take_fulfil().is_none());
        fulfil.value(int(index as i64 + 10));
        assert!(demand.deferred_call().is_none());
    }
    let root = finished(&mut request).unwrap();
    let Some(View::List(items)) = root.view() else {
        panic!("expected a list")
    };
    assert_eq!(items.iter().map(integer).collect::<Vec<_>>(), [10, 11]);
}

#[test]
fn a_resumed_entry_keeps_a_step_it_issues_after_waiting() {
    let mut bindings = Bindings::new();
    bindings.defer_all();
    let text =
        "extern fn first() -> Int\nextern fn write(n: Int) -> {}\nwrite(first())\nwrite(9)\n8";
    let program = program(Program::load_text(load(bindings), "input.gcsls", text));
    let mut first = program.test_request(Want::Look(program.root()));
    let first_call = waiting(&mut first).remove(0);
    assert_eq!(
        first_call
            .deferred_call()
            .unwrap()
            .operation()
            .name
            .as_ref(),
        "test:first"
    );
    drop(first);
    first_call.take_fulfil().unwrap().value(int(5));
    let mut second = program.test_request(Want::Look(program.root()));
    let demands = waiting(&mut second);
    assert_eq!(demands.len(), 2);
    assert!(program.root().view().is_none());
    drop(second);
    let unit = run(&mut SourceMap::new(), "unit", "{}").value.unwrap();
    for demand in demands {
        demand.take_fulfil().unwrap().value(unit.clone());
    }
    assert_eq!(
        integer(&finished(&mut program.test_request(Want::Look(program.root()))).unwrap()),
        8
    );
}

#[test]
fn a_host_can_return_a_lazy_argument_as_a_handle() {
    let issued = Arc::new(AtomicUsize::new(0));
    let count = issued.clone();
    let mut bindings = Bindings::new();
    bindings.operation("test:relay", |call: &OperationCall<'_>| {
        assert!(call.args()[0].view().is_none());
        Answer::Handle(call.args()[0].clone())
    });
    bindings.operation("test:read", move |_: &OperationCall<'_>| {
        count.fetch_add(1, Ordering::Relaxed);
        Answer::Value(int(12))
    });
    let text = "extern fn read(): Int\nextern fn relay(n: Int): Int\nrelay(read())";
    let program = program(Program::load_text(load(bindings), "input.gcsls", text));
    assert_eq!(
        integer(&finished(&mut program.test_request(Want::Look(program.root()))).unwrap()),
        12
    );
    assert_eq!(issued.load(Ordering::Relaxed), 1);
}

#[test]
fn a_loaded_definition_has_a_code_identity_and_place() {
    let identity = |text| {
        let program = program(Program::load_text(
            load(Bindings::new()),
            "/src/input.gcsls",
            text,
        ));
        let handle = finished(&mut program.test_request(Want::Look(program.root()))).unwrap();
        let Some(View::Callable(callable)) = handle.view() else {
            panic!("expected a callable")
        };
        let definition = callable.definition().expect("a named definition");
        assert_eq!(definition.name.as_ref(), "f");
        assert_eq!(definition.directory, Path::new("/src"));
        assert_eq!(definition.place.file.index(), 0);
        definition.identity().clone()
    };
    let base = identity("fn f(x: Int): Int { x + 1 }\nf");
    assert_eq!(
        base,
        identity("# comment\nfn ignored(): Int { 0 }\nfn f(x: Int): Int { x + 1 }\nf")
    );
    assert_ne!(base, identity("fn f(x: Int): Int { x + 2 }\nf"));
}

#[test]
fn a_loaded_definition_of_a_kind_has_its_kind_and_name() {
    let text = "defkind test<R>(_name: String, body: () -> R) -> R { body() }\ntest boots(n: Int) { n }\ntest dev.peios.installerd() { 1 }\n[test@boots, test@dev.peios.installerd]";
    let program = program(Program::load_text(
        load(Bindings::new()),
        "/src/input.gcsls",
        text,
    ));
    let handle = finished(&mut program.test_request(Want::Look(program.root()))).unwrap();
    let Some(View::List(items)) = handle.view() else {
        panic!("expected a list")
    };
    let definitions: Vec<(String, String)> = items
        .iter()
        .map(|item| {
            let item = finished(&mut program.test_request(Want::Look(item.clone()))).unwrap();
            let Some(View::Callable(callable)) = item.view() else {
                panic!("expected a callable")
            };
            let definition = callable.definition().expect("a named definition");
            (definition.kind.to_string(), definition.name.to_string())
        })
        .collect();
    assert_eq!(
        definitions,
        [
            ("test".to_owned(), "boots".to_owned()),
            ("test".to_owned(), "dev.peios.installerd".to_owned()),
        ]
    );
}

#[test]
fn a_view_uses_the_actual_key_to_type_a_present_field_without_forcing_it() {
    let mut bindings = Bindings::new();
    bindings.function("test:read", || -> i64 { panic!("the field is lazy") });
    let p = program(Program::load_text(
        load(bindings),
        "input.gcsls",
        r#"extern fn read(): Int
type Data = { priority: String; x?: Int; absent?: Bool; [Int]: String }
let xs: Data = { [1] = "hello"; x = read(); priority = "high" }
xs"#,
    ));
    let entries = fields(&p);
    assert_eq!(entries.len(), 3);
    for (key, field) in entries {
        let expected = match key.as_name() {
            Some("x") => {
                assert!(field.view().is_none());
                "Int"
            }
            Some("priority") => "String",
            None if key.same(&gcsl2::Key::from_value(int(1))) => "String",
            _ => panic!("unexpected field {key:?}"),
        };
        assert_eq!(field.ty().to_string(), expected);
    }
}

#[test]
fn view_types_follow_keys_through_maps_overlaps_and_reordered_records() {
    let cases: &[(&str, &[&str])] = &[
        (
            r#"let xs: { [Int]: String } = { [1] = "a" }; xs"#,
            &["String"],
        ),
        (
            r#"let xs: { [String]: String } = { x = "a" }; xs"#,
            &["String"],
        ),
        (
            r#"let xs: { [Any]: Int } = { [1] = 7; x = 42 }; xs"#,
            &["Int", "Int"],
        ),
        (
            r#"let xs: { [Bool]: String; [Int]: Bool } = { [true] = "hi"; [1] = true }; xs"#,
            &["String", "Bool"],
        ),
        (
            r#"type Port = distinct Int
let xs: { [Port]: String } = { [Port{123}] = "http" }; xs"#,
            &["String"],
        ),
        (
            r#"let xs: { [List<Int>]: String } = { [[1,2]] = "hi" }; xs"#,
            &["String"],
        ),
        (
            r#"let xs: { n: Int; [String]: String } = { n = 42; x = "other" }; xs"#,
            &["Int", "String"],
        ),
        (
            r#"let xs: { x?: Int; [String]: Int } = { x = 1 }; xs"#,
            &["Int"],
        ),
        (
            r#"let xs: { x?: Int; [String]: Int | String } = { x = 1; y = "hi" }; xs"#,
            &["Int | String", "Int | String"],
        ),
        (
            r#"let xs: { b: String; a: Int } = { a = 1; b = "hi" }; xs"#,
            &["Int", "String"],
        ),
    ];
    for &(text, expected) in cases {
        let p = program(Program::load_text(
            load(Bindings::new()),
            "input.gcsls",
            text,
        ));
        let entries = fields(&p);
        let actual = entries
            .iter()
            .map(|(_, handle)| handle.ty().to_string())
            .collect::<Vec<_>>();
        assert_eq!(actual, expected, "{text}");
    }
}

#[test]
fn a_property_conversion_that_would_fail_is_reported_at_load() {
    let huge = "9".repeat(400);
    for declaration in [
        format!("property p(value: Float)\n#[p({huge})]"),
        format!("property p(values: List<Float>)\n#[p([1, {huge}])]"),
        format!("property p(data: {{ n: Float }} = {{ n = {huge} }})\n#[p]"),
    ] {
        let loaded = Program::load_text(
            load(Bindings::new()),
            "input.gcsls",
            &format!("{declaration} fn f(): Int {{ 1 }}\nf"),
        );
        assert!(
            loaded.program.is_none()
                && loaded.diagnostics.iter().any(|diagnostic| {
                    diagnostic.is_error() && diagnostic.message.contains("too large")
                }),
            "{:?}",
            loaded.diagnostics
        );
    }
    // The size alone is no error. This property keeps the integer as it is.
    program(Program::load_text(
        load(Bindings::new()),
        "input.gcsls",
        &format!("property p(value: Int)\n#[p({huge})] fn f(): Int {{ 1 }}\nf"),
    ));
}

#[test]
fn a_definition_shares_its_computed_properties_with_later_reads() {
    let program = program(Program::load_text(
        load(Bindings::new()),
        "input.gcsls",
        "property p(x: Float)\n#[p(7)] fn f(): Int { 1 }\nf",
    ));
    let handle = finished(&mut program.test_request(Want::Look(program.root()))).unwrap();
    let Some(View::Callable(callable)) = handle.view() else {
        panic!("expected a function")
    };
    let first = callable.definition().unwrap();
    let second = callable.definition().unwrap();
    assert_eq!(first.properties().len(), 1);
    assert!(std::ptr::eq(first.properties(), second.properties()));
}

#[test]
fn a_loaded_definition_has_the_properties_put_on_it() {
    // Each converted to its parameters' types and given its defaults, as
    // a call of a function of the same parameters converts them; a
    // repeated one as a list, in the order written; none for one with
    // none.
    let text = "property timeout(seconds: Float)\nproperty repeated tag(name: String)\nproperty retries(count: Int = 3, meta: { a: Int } = { a = 1; b = 2 })\nlet limit = 30\n#[timeout(limit)] #[tag(\"vm\")] #[tag(\"slow\")] #[retries] fn f(): Int { 1 }\nfn g(): Int { 2 }\n[f, g]";
    let program = program(Program::load_text(
        load(Bindings::new()),
        "/src/input.gcsls",
        text,
    ));
    let handle = finished(&mut program.test_request(Want::Complete(program.root()))).unwrap();
    let Some(View::List(items)) = handle.view() else {
        panic!("expected a list")
    };
    let definitions: Vec<gcsl2::Definition> = items[..2]
        .iter()
        .map(|item| {
            let Some(View::Callable(callable)) = item.view() else {
                panic!("expected a callable")
            };
            callable.definition().expect("a named definition")
        })
        .collect();
    let properties: Vec<Vec<(String, String)>> = definitions
        .iter()
        .map(|definition| {
            definition
                .properties()
                .iter()
                .map(|(key, value)| (key.to_string(), value.to_string()))
                .collect()
        })
        .collect();
    let pair = |key: &str, value: &str| (key.to_owned(), value.to_owned());
    assert_eq!(
        properties,
        [
            vec![
                pair("test:timeout", "{ seconds = 30.0 }"),
                pair("test:tag", "[{ name = \"vm\" }, { name = \"slow\" }]"),
                pair("test:retries", "{ count = 3; meta = { a = 1 } }"),
            ],
            Vec::new(),
        ]
    );
    // What a call of a function of the same parameters gives.
    let mut sources = SourceMap::new();
    let called = run(
        &mut sources,
        "called",
        "let limit = 30\nfn asCalled(seconds: Float, count: Int = 3, meta: { a: Int } = { a = 1; b = 2 }) { [{ seconds = seconds }, { count = count; meta = meta }] }\nasCalled(limit)",
    );
    assert_eq!(
        called.value.expect("it runs").to_string(),
        format!("[{}, {}]", properties[0][0].1, properties[0][2].1)
    );
}

#[test]
fn a_constant_named_inside_a_block_means_what_it_means_where_it_is_declared() {
    // `x`, declared in a function's body, names `limit`, which a binding
    // of the block where `x` is named shadows.
    let text = "property tag(names: List<Int>)\nfn outer() {\n    let limit = 30\n    let x = [limit]\n    let suite = { let limit = \"s\"; size = 1; #[tag(x)] fn f(): String { limit } }\n    suite.f\n}\nouter()";
    let program = program(Program::load_text(
        load(Bindings::new()),
        "/src/input.gcsls",
        text,
    ));
    let handle = finished(&mut program.test_request(Want::Look(program.root()))).unwrap();
    let Some(View::Callable(callable)) = handle.view() else {
        panic!("expected a callable")
    };
    let definition = callable.definition().expect("a named definition");
    let properties: Vec<(String, String)> = definition
        .properties()
        .iter()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect();
    assert_eq!(
        properties,
        [("test:tag".to_owned(), "{ names = [30] }".to_owned())]
    );
}

#[test]
fn a_view_keeps_the_module_in_a_type_mark() {
    let text = "type Port = distinct Int\nPort{ 8 }";
    let program = program(Program::load_text(
        load(Bindings::new()),
        "input.gcsls",
        text,
    ));
    let value = finished(&mut program.test_request(Want::Look(program.root()))).unwrap();
    let Some(View::Marked { ty, payload }) = value.view() else {
        panic!("expected the declared type's mark");
    };
    assert_eq!(ty.shown().as_ref(), "test:Port");
    assert_eq!(ty.display_name(), "Port");
    assert!(matches!(payload.ty(), gcsl2::RtType::Int));
}

#[test]
fn the_public_types_can_cross_threads() {
    fn shared<T: Send + Sync>() {}
    fn send<T: Send>() {}
    shared::<Program>();
    shared::<Handle>();
    shared::<Bindings>();
    shared::<gcsl2::Pending>();
    shared::<Demand>();
    send::<gcsl2::Request>();
    send::<Fulfil>();
}

#[test]
fn earlier_host_cases_agree_across_eight_request_threads() {
    replay::compare(&[
        (
            stringify!(debug_without_a_host_leaves_the_argument_lazy),
            debug_without_a_host_leaves_the_argument_lazy,
        ),
        (
            stringify!(a_host_can_replace_io_for_the_program_and_the_prelude),
            a_host_can_replace_io_for_the_program_and_the_prelude,
        ),
        (
            stringify!(a_standard_replacement_may_strengthen_an_operation),
            a_standard_replacement_may_strengthen_an_operation,
        ),
        (
            stringify!(a_standard_replacement_must_keep_the_standard_signatures),
            a_standard_replacement_must_keep_the_standard_signatures,
        ),
        (
            stringify!(a_host_module_named_io_must_be_declared_a_replacement),
            a_host_module_named_io_must_be_declared_a_replacement,
        ),
        (
            stringify!(a_standard_writer_failure_is_caught_as_an_io_error),
            a_standard_writer_failure_is_caught_as_an_io_error,
        ),
        (
            stringify!(print_aborts_with_the_writers_original_error),
            print_aborts_with_the_writers_original_error,
        ),
        (
            stringify!(print_aborts_with_an_error_from_to_string),
            print_aborts_with_an_error_from_to_string,
        ),
        (
            stringify!(a_request_reports_abort_reasons_and_traces),
            a_request_reports_abort_reasons_and_traces,
        ),
        (
            stringify!(an_error_abort_forwarded_by_a_host_stays_an_abort_when_shared),
            an_error_abort_forwarded_by_a_host_stays_an_abort_when_shared,
        ),
        (
            stringify!(a_host_answers_with_a_value),
            a_host_answers_with_a_value,
        ),
        (
            stringify!(a_host_answers_with_a_declared_error),
            a_host_answers_with_a_declared_error,
        ),
        (
            stringify!(a_pending_result_settles_on_another_thread),
            a_pending_result_settles_on_another_thread,
        ),
        (
            stringify!(answers_that_break_the_declaration_abort),
            answers_that_break_the_declaration_abort,
        ),
        (
            stringify!(a_missing_binding_is_reported_where_it_is_used),
            a_missing_binding_is_reported_where_it_is_used,
        ),
        (
            stringify!(load_checks_names_and_declaration_kinds_even_when_unused),
            load_checks_names_and_declaration_kinds_even_when_unused,
        ),
        (
            stringify!(an_import_uses_the_first_module_name_the_loader_found),
            an_import_uses_the_first_module_name_the_loader_found,
        ),
        (
            stringify!(a_try_catches_an_ordered_calls_late_failure),
            a_try_catches_an_ordered_calls_late_failure,
        ),
        (
            stringify!(ordered_work_stays_with_the_file_after_a_request_is_abandoned),
            ordered_work_stays_with_the_file_after_a_request_is_abandoned,
        ),
        (
            stringify!(a_late_error_reports_the_files_overtaken_calls_once),
            a_late_error_reports_the_files_overtaken_calls_once,
        ),
        (
            stringify!(a_deferred_host_follows_the_line_across_a_failed_step_and_recovery),
            a_deferred_host_follows_the_line_across_a_failed_step_and_recovery,
        ),
        (
            stringify!(repeated_ordered_waits_keep_the_trace_and_wake_on_an_earlier_failure),
            repeated_ordered_waits_keep_the_trace_and_wake_on_an_earlier_failure,
        ),
        (
            stringify!(repeated_waits_for_shared_calls_preserve_order_and_the_first_trace),
            repeated_waits_for_shared_calls_preserve_order_and_the_first_trace,
        ),
        (
            stringify!(an_earlier_failure_overtakes_a_later_failure_but_not_recovery_work),
            an_earlier_failure_overtakes_a_later_failure_but_not_recovery_work,
        ),
        (
            stringify!(a_host_can_give_a_handle_after_a_stop),
            a_host_can_give_a_handle_after_a_stop,
        ),
        (
            stringify!(a_reentrant_request_can_detect_a_cycle_through_its_callback),
            a_reentrant_request_can_detect_a_cycle_through_its_callback,
        ),
        (
            stringify!(a_failure_has_a_diagnostic_when_its_message_needs_a_host),
            a_failure_has_a_diagnostic_when_its_message_needs_a_host,
        ),
        (
            stringify!(a_host_that_answers_nothing_can_look_at_pure_fields),
            a_host_that_answers_nothing_can_look_at_pure_fields,
        ),
        (
            stringify!(defer_all_reports_the_calls_found_by_a_complete_request),
            defer_all_reports_the_calls_found_by_a_complete_request,
        ),
        (
            stringify!(a_resumed_entry_keeps_a_step_it_issues_after_waiting),
            a_resumed_entry_keeps_a_step_it_issues_after_waiting,
        ),
        (
            stringify!(a_host_can_return_a_lazy_argument_as_a_handle),
            a_host_can_return_a_lazy_argument_as_a_handle,
        ),
        (
            stringify!(a_loaded_definition_has_a_code_identity_and_place),
            a_loaded_definition_has_a_code_identity_and_place,
        ),
        (
            stringify!(a_view_uses_the_actual_key_to_type_a_present_field_without_forcing_it),
            a_view_uses_the_actual_key_to_type_a_present_field_without_forcing_it,
        ),
        (
            stringify!(view_types_follow_keys_through_maps_overlaps_and_reordered_records),
            view_types_follow_keys_through_maps_overlaps_and_reordered_records,
        ),
        (
            stringify!(a_view_keeps_the_module_in_a_type_mark),
            a_view_keeps_the_module_in_a_type_mark,
        ),
        (
            stringify!(the_public_types_can_cross_threads),
            the_public_types_can_cross_threads,
        ),
    ]);
}

#[test]
fn a_deferred_calls_call_only_callable_lasts_until_the_call_is_answered() {
    use gcsl2::{Callable, FromGcsl};

    let mut bindings = Bindings::new();
    bindings.defer_all();
    let text = "extern fn apply(f: (Int): Int): Int\napply(x => x * 10)";
    let program = program(Program::load_text(load(bindings), "input.gcsls", text));
    let mut request = program.test_request(Want::Look(program.root()));
    let demand = waiting(&mut request).remove(0);
    let callable = {
        let call = demand.deferred_call().unwrap();
        Callable::from_gcsl(&call.args()[0]).unwrap()
    };
    let call = |n: i64| {
        let arg = program.handle(Value::Int(n.into())).unwrap();
        finished(&mut program.test_request(Want::Call {
            callable: callable.clone(),
            args: vec![arg],
        }))
    };
    // Before the call is answered, the host can call it, as often as it
    // needs to.
    assert_eq!(integer(&call(2).unwrap()), 20);
    assert_eq!(integer(&call(3).unwrap()), 30);
    demand.take_fulfil().unwrap().value(int(7));
    assert_eq!(integer(&finished(&mut request).unwrap()), 7);
    // After, it cannot.
    let failure = call(4).unwrap_err();
    assert!(
        failure.diagnostic.primary.message.contains("call-only"),
        "{:?}",
        failure.diagnostic
    );
}
