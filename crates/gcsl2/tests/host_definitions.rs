//! What a host can discover and call without evaluating a file.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use gcsl2::{
    Bindings, DefinitionEntry, Handle, Int, Load, Loaded, MemoryHost, Options, Program, RtType,
    Sequential, Session, Stop, Value, View, Want,
};

fn load(files: Arc<MemoryHost>, bindings: Bindings) -> Load<'static> {
    Load {
        files,
        options: Options::new(),
        module_name: Some("app"),
        jobs: &Sequential,
        bindings,
    }
}

fn program(loaded: Loaded) -> Program {
    loaded
        .program
        .unwrap_or_else(|| panic!("{:?}", loaded.diagnostics))
}

fn integer(handle: &Handle) -> i64 {
    let Some(View::Int(value)) = handle.view() else {
        panic!("expected an integer")
    };
    value.to_i64().unwrap()
}

fn call(entry: DefinitionEntry, args: Vec<Handle>) -> Want {
    Want::Call {
        callable: entry.callable,
        args,
    }
}

#[test]
fn directory_declarations_match_analysis_and_reuse_callable_metadata() {
    let files = Arc::new(
        MemoryHost::new()
            .with_file(
                "/app/mod.gcsl",
                "defkind build<R>(_name: String, body: Thunk<R>): R { body() }",
            )
            .with_file(
                "/app/main.gcsl",
                r#"import test, timeout from "runner"
#[timeout(3)] test boots() { 1 }
fn ordinary(): Int { 2 }
let test local() { ordinary() }
local-result = test@local()
"#,
            )
            .with_file("/app/more.gcsl", "build dev.peios.app() { 3 }")
            .with_file(
                "/runner/mod.gcsl",
                "property timeout(seconds: Int)
defkind test<R>(_name: String, body: () -> R) -> R { body() }
test library() { 4 }",
            )
            .with_module("runner", "/runner"),
    );
    let main = Path::new("/app/main.gcsl");
    let app = program(Program::load_file(load(files.clone(), Bindings::nothing()), main).unwrap());
    let mut session = Session::new(files, &Options::new());
    let analysis = session.analyze_file(&Sequential, main).unwrap();
    let mut symbols = analysis
        .symbols()
        .filter(|(_, symbol)| symbol.kind().is_some())
        .map(|(_, symbol)| {
            let place = symbol.declared[0];
            (
                session.sources().file(place.file).name().to_string(),
                place.range.start(),
                symbol.name.to_string(),
            )
        })
        .collect::<Vec<_>>();
    symbols.sort();
    let places = |entry: DefinitionEntry| {
        let definition = entry.definition;
        let other = entry.callable.definition().unwrap();
        assert_eq!(definition.identity(), other.identity());
        assert_eq!(definition.place, other.place);
        let place = definition.place;
        let file = app.sources().file(place.file);
        (
            file.name().to_string(),
            place.range.start(),
            format!("{}@{}", definition.kind, definition.name),
        )
    };
    let mut listed: Vec<_> = app.definitions().map(places).collect();
    assert_eq!(listed.len(), 3);
    assert_eq!(
        listed,
        app.definitions_in(Path::new("/app"))
            .map(places)
            .collect::<Vec<_>>()
    );
    let mut library = app.definitions_in(Path::new("/runner"));
    let lib = library.next().unwrap();
    assert!(library.next().is_none());
    assert_eq!(&*lib.definition.name, "library");
    assert_eq!(lib.definition.directory, Path::new("/runner"));
    listed.push(places(lib));
    listed.sort();
    assert_eq!(listed, symbols);
    assert!(app.definitions_in(Path::new("/unloaded")).next().is_none());

    let test = app
        .definitions()
        .find(|d| &*d.definition.name == "boots")
        .unwrap();
    assert_eq!(test.definition.directory, Path::new("/app"));
    assert_eq!(&*test.kind_key, "runner:test");
    assert_eq!(&*test.kind_name, "test");
    assert!(test.member.is_none());
    let [(key, value)] = test.definition.properties() else {
        panic!("expected timeout")
    };
    assert_eq!(&**key, "runner:timeout");
    assert_eq!(value.to_string(), "{ seconds = 3 }");
    let build = app
        .definitions()
        .find(|d| &*d.kind_name == "build")
        .unwrap();
    assert_eq!(&*build.kind_key, "app:build");
    assert_eq!(&*build.definition.name, "dev.peios.app");
}

#[test]
fn reexports_do_not_move_definitions_or_duplicate_them() {
    let files = MemoryHost::new()
        .with_file("/app/mod.gcsl", "")
        .with_file("/app/main.gcsl", "import test from api\ntest local() { 1 }")
        .with_file("/app/api/mods.gcsl", "export test, test@boots from lib")
        .with_file("/app/lib/kinds.gcsl", "defkind test<R>(_name: String, body: Thunk<R>): R { body() }\nsize = 10\ntest boots() { size + 1 }");
    let app = program(
        Program::load_file(
            load(Arc::new(files), Bindings::nothing()),
            Path::new("/app/main.gcsl"),
        )
        .unwrap(),
    );
    assert_eq!(app.definitions().count(), 1);
    assert_eq!(app.definitions_in(Path::new("/app/api")).count(), 0);
    let mut entries = app.definitions_in(Path::new("/app/lib"));
    let entry = entries.next().unwrap();
    assert_eq!(&*entry.definition.name, "boots");
    assert!(entries.next().is_none());
    let stop = app.request(call(entry, vec![])).run();
    let Stop::Finished(Ok(value)) = stop else {
        panic!("expected a value, got {stop:?}")
    };
    assert_eq!(integer(&value), 11);
}

#[test]
fn a_kind_keeps_its_declaring_module_when_reexported_from_another() {
    let files = MemoryHost::new()
        .with_file("/app/mod.gcsl", "import test from api\ntest boots() { 1 }")
        .with_file("/app/api/tests.gcsl", "export test from \"runner\"")
        .with_file(
            "/runner/mod.gcsl",
            "defkind test<R>(_name: String, body: Thunk<R>): R { body() }",
        )
        .with_module("runner", "/runner");
    let app = program(
        Program::load_file(
            load(Arc::new(files), Bindings::nothing()),
            Path::new("/app/mod.gcsl"),
        )
        .unwrap(),
    );
    let entry = app.definitions().next().unwrap();
    assert_eq!(&*entry.kind_key, "runner:test");
    assert_eq!(&*entry.kind_name, "test");
    assert_eq!(&*entry.definition.kind, "test");
    assert_eq!(&*entry.definition.name, "boots");
    assert!(app.definitions_in(Path::new("/runner")).next().is_none());
    assert!(app.definitions_in(Path::new("/app/api")).next().is_none());
}

#[test]
fn passing_a_listed_entry_back_into_gcsl_keeps_its_original_fields() {
    let files = MemoryHost::new()
        .with_file("/app/mod.gcsl", "defkind test<R>(_name: String, body: Thunk<R>): R { body() }\nsize = 10\ntest boots() { size }")
        .with_file("/app/main.gcsl", "extern fn chosen(): (): Int\nlet group = { size = 99; f = chosen() }\ngroup.f()");
    let mut bindings = Bindings::nothing();
    bindings.defer_all();
    let app = program(
        Program::load_file(load(Arc::new(files), bindings), Path::new("/app/main.gcsl")).unwrap(),
    );
    let mut request = app.request(Want::Look(app.root()));
    let Stop::Waiting(demands) = request.run() else {
        panic!("expected chosen()")
    };
    let entry = app.definitions().next().unwrap();
    demands[0]
        .take_fulfil()
        .unwrap()
        .handle(entry.callable.handle().clone());
    let stop = request.run();
    let Stop::Finished(Ok(value)) = stop else {
        panic!("expected a result, got {stop:?}")
    };
    assert_eq!(integer(&value), 10);
}

#[test]
fn concurrent_lists_preserve_both_same_named_file_private_entries() {
    let files = MemoryHost::new()
        .with_file(
            "/app/mod.gcsl",
            "defkind test<R>(_name: String, body: Thunk<R>): R { body() }",
        )
        .with_file("/app/a.gcsl", "let test local() { 1 }")
        .with_file("/app/b.gcsl", "let test local() { 2 }");
    let app = program(
        Program::load_file(
            load(Arc::new(files), Bindings::nothing()),
            Path::new("/app/a.gcsl"),
        )
        .unwrap(),
    );
    let workers = std::sync::Barrier::new(4);
    std::thread::scope(|threads| {
        let results = (0..4)
            .map(|_| {
                threads.spawn(|| {
                    workers.wait();
                    app.definitions()
                        .map(|entry| {
                            assert_eq!(&*entry.definition.name, "local");
                            let id = entry.definition.identity().clone();
                            let place = entry.definition.place;
                            let Stop::Finished(Ok(value)) = app.request(call(entry, vec![])).run()
                            else {
                                panic!("expected a result")
                            };
                            (id, place, integer(&value))
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect::<Vec<_>>();
        let mut results = results.into_iter().map(|join| join.join().unwrap());
        let first = results.next().unwrap();
        assert_eq!(first.len(), 2);
        assert_ne!(first[0].1.file, first[1].1.file);
        assert_ne!(first[0].2, first[1].2);
        for result in results {
            assert_eq!(result, first);
        }
    });
}

#[test]
fn listing_preserves_which_files_own_the_main_lines() {
    let files = MemoryHost::new()
        .with_file("/app/mod.gcsl", "")
        .with_file("/app/main.gcsl", "import test from runner\ntest local() { 1 }\n42")
        .with_file("/app/other.gcsl", "extern fn other() -> {}\nother()")
        .with_file("/app/runner/tests.gcsl", "extern fn setup() -> {}\nsetup()\ndefkind test<R>(_name: String, body: Thunk<R>): R { body() }\ntest boots() { 2 }");
    let calls = Arc::new(AtomicUsize::new(0));
    let mut bindings = Bindings::nothing();
    let count = calls.clone();
    bindings.function("app:setup", move || {
        count.fetch_add(1, Ordering::Relaxed);
    });
    bindings.function("app:other", || -> () {
        panic!("nothing mentions other.gcsl");
    });
    let app = program(
        Program::load_file(load(Arc::new(files), bindings), Path::new("/app/main.gcsl")).unwrap(),
    );
    assert_eq!(app.definitions().count(), 1);
    let entry = app.definitions_in(Path::new("/app/runner")).next().unwrap();
    let stop = app.request(call(entry, vec![])).run();
    let Stop::Finished(Ok(value)) = stop else {
        panic!("expected a value, got {stop:?}")
    };
    assert_eq!(integer(&value), 2);
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    let Stop::Finished(Ok(value)) = app.request(Want::Look(app.root())).run() else {
        panic!("expected a file value")
    };
    assert_eq!(integer(&value), 42);
    assert_eq!(calls.load(Ordering::Relaxed), 1);
}

#[test]
fn script_definitions_do_not_join_a_directory_at_the_same_path() {
    let files = MemoryHost::new()
        .with_file("/app/mod.gcsl", "defkind test<R>(_name: String, body: Thunk<R>): R { body() }\ntest directory() { 1 }")
        .with_file("/app/main.gcsl", "import \"./other.gcsls\"\nother")
        .with_file("/app/other.gcsls", "defkind test<R>(_name: String, body: Thunk<R>): R { body() }\ntest standalone() { 2 }\n3");
    let files = Arc::new(files);
    let app = program(
        Program::load_file(
            load(files.clone(), Bindings::nothing()),
            Path::new("/app/main.gcsl"),
        )
        .unwrap(),
    );
    let dir: Vec<_> = app
        .definitions_in(Path::new("/app"))
        .map(|entry| entry.definition.name)
        .collect();
    assert_eq!(dir, vec![Arc::<str>::from("directory")]);
    let script = program(
        Program::load_file(
            load(files, Bindings::nothing()),
            Path::new("/app/other.gcsls"),
        )
        .unwrap(),
    );
    assert_eq!(
        &*script.definitions().next().unwrap().definition.name,
        "standalone"
    );
}

const EFFECTS: &str = r#"
extern fn issue(n: Int) -> Int
defkind test<R>(_name: String, body: () -> R) -> R { body() }
let base = 2
test boots(n: Int) { issue(base + n) }
issue(100)
"#;

fn effectful(bindings: Bindings) -> Program {
    program(Program::load_text(
        load(Arc::new(MemoryHost::new()), bindings),
        "input.gcsls",
        EFFECTS,
    ))
}

fn boots(app: &Program) -> Want {
    let mut entries = app.definitions();
    let entry = entries.next().unwrap();
    assert!(entries.next().is_none());
    assert_eq!(entry.callable.is_pure(), Some(false));
    assert!(matches!(entry.callable.handle().ty(), RtType::Callable(_)));
    call(entry, vec![app.handle(Value::Int(Int::from(5))).unwrap()])
}

#[test]
fn listing_issues_nothing_and_calling_does_not_run_the_main_line() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut bindings = Bindings::nothing();
    let count = calls.clone();
    bindings.function("app:issue", move |n: i64| {
        count.fetch_add(1, Ordering::Relaxed);
        n + 1
    });
    let app = effectful(bindings);
    let mut request = app.request(boots(&app));
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    let Stop::Finished(Ok(value)) = request.run() else {
        panic!("expected the call to finish")
    };
    assert_eq!(integer(&value), 8);
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    let Stop::Finished(Ok(value)) = app.request(Want::Look(app.root())).run() else {
        panic!("expected the file to finish")
    };
    assert_eq!(integer(&value), 101);
    assert_eq!(calls.load(Ordering::Relaxed), 2);
}

#[test]
fn listing_works_while_a_call_is_pending_with_or_without_recording() {
    for record in [false, true] {
        let mut bindings = Bindings::nothing();
        if record {
            bindings.defer_all();
        }
        let app = effectful(bindings);
        let mut request = app.request(boots(&app));
        let Stop::Waiting(demands) = request.run() else {
            panic!("expected a demand")
        };
        let [demand] = &*demands else {
            panic!("only the test runs")
        };
        assert_eq!(app.definitions().count(), 1);
        if record {
            let operation = demand.deferred_call().unwrap();
            assert_eq!(&*operation.operation().name, "app:issue");
            demand
                .take_fulfil()
                .unwrap()
                .value(Value::Int(Int::from(9)));
            let Stop::Finished(Ok(value)) = request.run() else {
                panic!("expected the answer")
            };
            assert_eq!(integer(&value), 9);
        } else {
            assert!(demand.deferred_call().is_none());
            assert!(demand.take_fulfil().is_none());
        }
    }
}

#[test]
fn keyed_kinds_share_a_key_but_keep_their_member() {
    let mut options = load(Arc::new(MemoryHost::new()), Bindings::nothing());
    options.module_name = None;
    let app = program(Program::load_text(
        options,
        "keys.gcsls",
        r#"
type Tool = enum
type Tool::C = {}
type Tool::Rust = {}
defkind Tool<T: Tool>(_name: String, _member: Type<T>, body: Thunk<Int>): Int { body() }
Tool::C stable() { 1 }
Tool::Rust stable() { 2 }
let nested = { Tool::C private() { 3 } }
nested
"#,
    ));
    let mut values = app
        .definitions()
        .map(|entry| {
            assert_eq!(&*entry.kind_key, "Tool");
            assert_eq!(&*entry.kind_name, "Tool");
            assert_eq!(&*entry.definition.name, "stable");
            let Some(RtType::Named(member)) = &entry.member else {
                panic!("expected a member")
            };
            assert_eq!(entry.definition.kind, member.name);
            let name = member.name.clone();
            let Stop::Finished(Ok(value)) = app.request(call(entry, vec![])).run() else {
                panic!("expected a value")
            };
            (name, integer(&value))
        })
        .collect::<Vec<_>>();
    values.sort();
    assert_eq!(
        values,
        vec![("Tool::C".into(), 1), ("Tool::Rust".into(), 2)]
    );
}
