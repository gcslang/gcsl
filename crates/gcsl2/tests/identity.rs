//! A definition's identity, found from the program checking gives: the
//! same however its file is formatted, commented or ordered, and for each
//! build of it, and different when anything it does changes.
//!
//! Check identities both through the public loader and with definitions
//! lowered in place by `Declared::check_program`.

use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use gcsl2::{
    Answer, Bindings, Handle, HostData, Load, MemoryHost, Need, Operation, OperationCall, Options,
    Sequential, Stop, Value, View, Want,
};
use gcsl2_diagnostics::SourceMap;
use gcsl2_runtime::ir::Program;
use gcsl2_runtime::{CodeIdentities, Identity};

/// The program of `text`, checked as a file of a unit of its own. `before`
/// files are added to the sources first, so that the file's number differs
/// from one build to another.
fn program(text: &str, before: usize) -> Arc<Program> {
    program_of(text, before, false)
}

fn program_of(text: &str, before: usize, directory: bool) -> Arc<Program> {
    let mut sources = SourceMap::new();
    for index in 0..before {
        sources.add(format!("other{index}.gcsl"), "1");
    }
    let file = sources.add("main.gcsl", text);
    let parse = gcsl2_syntax::parse(file, text);
    let prelude_file = sources.add("prelude.gcsl", gcsl2_check::PRELUDE);
    let prelude = gcsl2_syntax::parse(prelude_file, gcsl2_check::PRELUDE);
    let mut modules = gcsl2_check::Modules::new();
    let unit = modules.add(gcsl2_check::Unit {
        name: String::new(),
        files: vec![gcsl2_check::UnitFile {
            file,
            parse: parse.clone(),
            prelude: None,
        }],
        parent: None,
        directory,
        declarations: None,
        shared: None,
    });
    let declared = Arc::new(gcsl2_check::Declared::new(
        modules,
        (prelude_file, &prelude),
    ));
    let checked = declared.check_program(unit, file, None);
    let errors: Vec<_> = parse
        .diagnostics()
        .iter()
        .chain(&checked.diagnostics)
        .filter(|diagnostic| diagnostic.is_error())
        .map(|diagnostic| diagnostic.message.clone())
        .collect();
    assert!(errors.is_empty(), "{text}: {errors:?}");
    Arc::new(checked.program.expect("a program with no errors is built"))
}

/// The identity of the one top-level definition named `name` that
/// `identities` finds.
fn definition(identities: &mut CodeIdentities, name: &str) -> Identity {
    let found: Vec<Identity> = identities
        .definitions()
        .into_iter()
        .filter(|(made, _)| &**made == name)
        .map(|(_, identity)| identity)
        .collect();
    assert_eq!(found.len(), 1, "one definition named `{name}`");
    found.into_iter().next().expect("one")
}

/// The identity of the definition `name` of `text`, built after `before`
/// other files.
fn identity(text: &str, name: &str, before: usize) -> Identity {
    definition(&mut CodeIdentities::new(program(text, before)), name)
}

const LINKED: &str =
    "fn double(n: Int): Int { n * 2 }\nfn total(n: Int): Int { double(n) + 3 }\ntotal";

fn loaded_identity(text: &str) -> Identity {
    let files = Arc::new(MemoryHost::new().with_file("/project/mod.gcsl", text));
    let loaded = gcsl2::Program::load_file(
        Load {
            files,
            options: Options::new(),
            module_name: None,
            jobs: &Sequential,
            bindings: Bindings::new(),
        },
        Path::new("/project/mod.gcsl"),
    )
    .unwrap();
    assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
    let program = loaded.program.unwrap();
    let Stop::Finished(Ok(handle)) = program.request(Want::Look(program.root())).run() else {
        panic!("the program gives a callable");
    };
    let Some(View::Callable(callable)) = handle.view() else {
        panic!("the program gives a callable")
    };
    callable.definition().unwrap().identity().clone()
}

fn load_values(text: &str, bindings: Bindings) -> gcsl2::Program {
    let loaded = gcsl2::Program::load_text(
        Load {
            files: Arc::new(MemoryHost::new()),
            options: Options::new(),
            module_name: Some("identity"),
            jobs: &Sequential,
            bindings,
        },
        "values.gcsls",
        text,
    );
    assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
    loaded.program.unwrap()
}

fn request(program: &gcsl2::Program, want: Want) -> Handle {
    let mut request = program.request(want);
    loop {
        match request.run() {
            Stop::Finished(result) => return result.unwrap(),
            Stop::Waiting(demands) => {
                let (send, receive) = std::sync::mpsc::channel();
                for demand in &demands {
                    let send = send.clone();
                    demand.on_settled(move || send.send(()).unwrap());
                }
                for _ in demands {
                    receive.recv().unwrap();
                }
            }
        }
    }
}

#[test]
fn made_identity_survives_evaluation_and_contents_match_by_value() {
    let program = load_values("let x = 1 + 2\nx", Bindings::new());
    let handle = program.root();
    let made = handle.identity();
    assert!(handle.contents_identity().is_none());
    request(&program, Want::Look(handle.clone()));
    let direct = program.handle(Value::Int(3.into())).unwrap();
    assert_eq!(made, handle.identity());
    assert_ne!(made, direct.identity());
    assert_eq!(handle.contents_identity(), direct.contents_identity());
    assert_eq!(Some(direct.identity()), direct.contents_identity());
    let literal = load_values("3", Bindings::new());
    assert_eq!(literal.root().identity(), direct.identity());
}

#[test]
fn a_document_read_depends_on_the_code_of_the_constructor_it_can_call() {
    let source = |offset| {
        format!(
            r#"
import "json"
type Count = distinct Int
fn Count(n: Int): Count {{ Count{{ n + {offset} }} }}
fn read(): Count {{ json.parse("1", into = Count) }}
read
"#
        )
    };
    assert_eq!(loaded_identity(&source(1)), loaded_identity(&source(1)));
    assert_ne!(loaded_identity(&source(1)), loaded_identity(&source(2)));
}

#[test]
fn callable_identity_includes_the_signature_an_open_type_test_can_observe() {
    let of = |param: &str, result: &str| {
        let source = format!("fn f(_x: {param}): {result} {{ 1 }}\nf");
        identity(&source, "f", 0)
    };
    assert_ne!(of("Int", "Int"), of("String", "Int"));
    assert_ne!(of("Int", "Int"), of("Int", "Any"));
}

#[test]
fn a_shared_return_type_has_a_stable_identity_without_expanding_every_path() {
    use std::fmt::Write;

    let mut source = String::from("type Leaf = distinct Int\nfn f() {\nlet x0 = Leaf{ 1 }\n");
    for i in 0..32 {
        writeln!(source, "let x{} = {{ left = x{i}; right = x{i} }}", i + 1).unwrap();
    }
    source.push_str("x32\n}\nf");
    assert_eq!(identity(&source, "f", 0), identity(&source, "f", 1));
}

#[test]
fn a_callback_conversion_is_part_of_its_contents_identity() {
    let contents = |ty: &str| {
        let program = load_values(
            &format!("fn show<T>(x: T): Any {{ x }}\nlet f: (Int): Any = show<{ty}>\nf"),
            Bindings::new(),
        );
        request(&program, Want::Look(program.root()))
            .contents_identity()
            .unwrap()
    };
    assert_eq!(contents("Float"), contents("Float"));
    assert_ne!(contents("Float"), contents("Int"));
}

#[test]
fn an_objects_contents_identity_follows_its_definitions_of_other_kinds() {
    // Objects that are equal, whose definitions differ, are different
    // values to a cache.
    let contents = |block: &str| {
        let program = load_values(
            &format!("defkind test<R>(_name: String, body: () -> R) -> R {{ body() }}\n{block}"),
            Bindings::new(),
        );
        let root = request(&program, Want::Complete(program.root()));
        root.contents_identity()
            .expect("a complete object has contents")
    };
    let plain = contents("{ size = 2 }");
    let held = contents("{ size = 2; test boots() { 1 } }");
    assert_ne!(plain, held);
    assert_ne!(held, contents("{ size = 2; test boots() { 3 } }"));
    assert_ne!(held, contents("{ size = 2; test other() { 1 } }"));
    assert_eq!(held, contents("{ size = 2; test boots() { 1 } }"));
}

#[test]
fn lazy_map_calls_keep_their_inputs_and_captures_after_computing() {
    fn items(source: &str, complete: bool) -> Vec<Identity> {
        let program = load_values(source, Bindings::new());
        let root = request(
            &program,
            if complete {
                Want::Complete(program.root())
            } else {
                Want::Look(program.root())
            },
        );
        let Some(View::List(items)) = root.view() else {
            panic!("a mapped list")
        };
        items.iter().map(Handle::identity).collect()
    }

    let captured = "let factor = 3\n[1, 2].map(x => x * factor)";
    for source in [
        captured,
        "fn scale(x: Int, by: Int = 10): Int { x * by }\n[1, 2].map(scale)",
        "type P = { n: Int }\nimpl P { fn add(k: Int): Int { this.n + k } }\n[1, 2].map(P{ n = 10 }.add)",
    ] {
        let pending = items(source, false);
        assert_eq!(pending, items(source, true), "{source}");
        assert_ne!(pending[0], pending[1], "{source}");
    }
    assert_ne!(
        items(captured, true),
        items(&captured.replace("= 3", "= 4"), true)
    );
}

#[test]
fn a_container_keeps_its_contents_identity_as_its_parts_are_computed() {
    let program = load_values("[1 + 2, 4 + 5]", Bindings::new());
    let root = request(&program, Want::Look(program.root()));
    let View::List(items) = root.view().unwrap() else {
        panic!("a list")
    };
    assert!(items[0].contents_identity().is_none());
    let made = root.identity();
    let contents = root.contents_identity().unwrap();
    request(&program, Want::Complete(root.clone()));
    assert_eq!(made, root.identity());
    assert_eq!(Some(contents), root.contents_identity());
    assert!(items[0].contents_identity().is_some());
}

#[test]
fn an_opaque_value_uses_its_hosts_identity() {
    struct FileId(u8);
    impl HostData for FileId {
        fn identity(&self) -> Identity {
            Identity::from_bytes(&[self.0])
        }

        fn debug(&self) -> String {
            "file".into()
        }
    }

    let mut bindings = Bindings::new();
    bindings.extern_type::<FileId>("identity:File");
    let program = load_values("extern type File\nFile", bindings);
    let handle = |id| {
        program
            .handle(program.wrap(Arc::new(FileId(id))).unwrap())
            .unwrap()
    };
    let left = handle(0);
    assert_eq!(left.identity(), handle(0).identity());
    assert_eq!(Some(left.identity()), left.contents_identity());
    assert_ne!(left.identity(), handle(1).identity());
}

#[test]
fn callables_compare_by_body_and_by_how_their_captures_were_made() {
    let program = load_values(
        "fn make(n: Int): (): Int { () => n }\n[make(2) == make(2), make(2) == make(1 + 1)]",
        Bindings::new(),
    );
    let root = request(&program, Want::Complete(program.root()));
    let View::List(items) = root.view().unwrap() else {
        panic!("a list")
    };
    assert!(matches!(items[0].view(), Some(View::Bool(true))));
    assert!(matches!(items[1].view(), Some(View::Bool(false))));
}

#[test]
fn a_one_shot_run_keeps_callable_equality() {
    let outcome = gcsl2::run(
        &mut SourceMap::new(),
        "one-shot.gcsls",
        "fn make(n: Int): (): Int { () => n }\n[make(2) == make(2), make(2) == make(1 + 1)]",
    );
    assert!(outcome.diagnostics.is_empty(), "{:?}", outcome.diagnostics);
    assert_eq!(outcome.value.unwrap().to_string(), "[true, false]");
}

struct Count {
    need: [Need; 1],
    calls: Arc<AtomicUsize>,
}

impl Operation for Count {
    fn call(&self, _: &OperationCall<'_>) -> Answer {
        self.calls.fetch_add(1, Ordering::Relaxed);
        Answer::Value(Value::Int(0.into()))
    }

    fn needs(&self) -> &[Need] {
        &self.need
    }
}

#[test]
fn unordered_keys_include_held_definitions_without_requiring_their_values() {
    let text = "extern fn inspectArg(arg: Any): Int
        defkind test<R>(_name: String, body: () -> R) -> R { body() }
        let suite = { size = 2; test boots() { 1 // 0 } }
        let copy = { ...suite }
        let other = { ...suite; test boots() { 3 } }
        [suite.test@boots, other.test@boots, inspectArg(suite), inspectArg(copy), inspectArg(other)]";
    for need in [Need::Look, Need::Parts(&Need::Look), Need::Complete] {
        for eager in [false, true] {
            let calls = Arc::new(AtomicUsize::new(0));
            let mut bindings = Bindings::new();
            bindings.operation(
                "identity:inspectArg",
                Count {
                    need: [need],
                    calls: calls.clone(),
                },
            );
            let program = load_values(text, bindings);
            let root = request(&program, Want::Look(program.root()));
            let View::List(items) = root.view().unwrap() else {
                panic!("a list")
            };
            if eager {
                for item in &items[..2] {
                    request(&program, Want::Look(item.clone()));
                }
            }
            for (item, expected) in items[2..].iter().zip([1, 1, 2]) {
                request(&program, Want::Look(item.clone()));
                assert_eq!(
                    calls.load(Ordering::Relaxed),
                    expected,
                    "{need:?}, eager {eager}"
                );
            }
        }
    }
}

#[test]
fn shared_argument_keys_keep_marks_and_the_requested_depth_across_threads() {
    let text = "type Deps = distinct List<Int>
        extern fn inspectArg(arg: Any): Int
        extern fn buildArg(arg: Any): Int
        let rest = (0..128).toList()
        let a = [1 + 2, ...rest]
        let b = [0 + 3, ...rest]
        let tagged = Deps{ a }
        [inspectArg(a), inspectArg(b), buildArg(a), buildArg(b), buildArg(tagged),
         inspectArg(a), inspectArg(b), buildArg(a), buildArg(b), buildArg(tagged)]";
    let mut bindings = Bindings::new();
    let shallow = Arc::new(AtomicUsize::new(0));
    let deep = Arc::new(AtomicUsize::new(0));
    for (op, depth, calls) in [
        ("identity:inspectArg", Need::Look, shallow.clone()),
        ("identity:buildArg", Need::Complete, deep.clone()),
    ] {
        bindings.operation(
            op,
            Count {
                need: [depth],
                calls,
            },
        );
    }
    let program = load_values(text, bindings);
    let root = request(&program, Want::Look(program.root()));
    let View::List(items) = root.view().unwrap() else {
        panic!("a list")
    };
    for group in items.chunks(5) {
        let start = std::sync::Barrier::new(group.len());
        std::thread::scope(|scope| {
            for item in group {
                scope.spawn(|| {
                    start.wait();
                    request(&program, Want::Look(item.clone()));
                });
            }
        });
        // A shallow request distinguishes the recipes for 3. In full
        // a and b are the same, but the mark still distinguishes tagged.
        assert_eq!(shallow.load(Ordering::Relaxed), 2);
        assert_eq!(deep.load(Ordering::Relaxed), 2);
    }
}

#[test]
fn shallow_shared_arguments_do_not_hide_failures_from_complete_requests() {
    let text = "extern fn inspectArg(arg: Any): Int
        extern fn buildArg(arg: Any): Int
        let deps = for i in 0..128 { [1 // (127 - i)] }
        [inspectArg(deps), inspectArg(deps), buildArg(deps)]";
    for need in [Need::Look, Need::Parts(&Need::Look)] {
        for warmed in [false, true] {
            let calls = Arc::new(AtomicUsize::new(0));
            let mut bindings = Bindings::new();
            for (op, depth) in [
                ("identity:inspectArg", need),
                ("identity:buildArg", Need::Complete),
            ] {
                bindings.operation(
                    op,
                    Count {
                        need: [depth],
                        calls: calls.clone(),
                    },
                );
            }
            let program = load_values(text, bindings);
            let root = request(&program, Want::Look(program.root()));
            let View::List(items) = root.view().unwrap() else {
                panic!("a list")
            };
            if warmed {
                for item in &items[..2] {
                    request(&program, Want::Look(item.clone()));
                }
            }
            let Stop::Finished(Err(failure)) = program.request(Want::Look(items[2].clone())).run()
            else {
                panic!("a complete request must reach the failing dependency")
            };
            assert!(failure.diagnostic.message.contains("zero"));
            assert_eq!(calls.load(Ordering::Relaxed), usize::from(warmed));
        }
    }
}

#[test]
fn unordered_sharing_uses_the_binding_depth_even_after_deeper_evaluation() {
    let text = "extern fn inspectArg(arg: Any): Int\n\
        let a = [1 + 2]\nlet b = [0 + 3]\nlet c = [1 + 2]\n\
        { first = a; left = inspectArg(a); right = inspectArg(b); again = inspectArg(c) }";
    for (need, expected) in [
        (Need::Lazy, 2),
        (Need::Look, 2),
        (Need::Parts(&Need::Look), 1),
        (Need::Complete, 1),
    ] {
        for eager in [false, true] {
            let calls = Arc::new(AtomicUsize::new(0));
            let mut bindings = Bindings::new();
            bindings.operation(
                "identity:inspectArg",
                Count {
                    need: [need],
                    calls: calls.clone(),
                },
            );
            let program = load_values(text, bindings);
            let root = request(&program, Want::Look(program.root()));
            let View::Object(fields) = root.view().unwrap() else {
                panic!("an object")
            };
            if eager {
                request(&program, Want::Complete(fields[0].1.clone()));
            }
            if eager {
                let start = std::sync::Barrier::new(8);
                std::thread::scope(|scope| {
                    for index in 0..8 {
                        let program = &program;
                        let start = &start;
                        let value = fields[1 + index % 3].1.clone();
                        scope.spawn(move || {
                            start.wait();
                            request(program, Want::Look(value));
                        });
                    }
                });
            } else {
                for (_, value) in &fields[1..] {
                    request(&program, Want::Look(value.clone()));
                }
            }
            assert_eq!(
                calls.load(Ordering::Relaxed),
                expected,
                "{need:?}, eager {eager}"
            );
        }
    }
}

#[test]
fn a_record_projection_uses_the_same_union_across_linked_fragments() {
    let text = r#"type B = { tag: "b"; n: Float; flag?: Bool }
type A = { tag: "a"; n: Int; flag?: Bool }
fn read(x: B | A) { x.n }
fn choose(): Int | Float { read({ tag = "a"; n = 3 }) }
choose"#;
    let loaded = loaded_identity(text);
    let direct = program_of(text, 5, true);
    assert_eq!(
        loaded,
        definition(&mut CodeIdentities::new(direct), "choose")
    );
    let p = load_values(&format!("{text}()"), Bindings::new());
    let result = request(&p, Want::Complete(p.root()));
    assert!(matches!(result.view(), Some(View::Int(_))));
}

#[test]
fn a_projection_selected_by_source_shape_has_a_stable_identity() {
    let text = "fn choose(x: { a: Int } | { a: String; b: Int }): { a: Int } | { b: Float } { x }
choose";
    let direct = program_of(text, 5, true);
    let loaded = loaded_identity(text);
    assert_eq!(
        loaded,
        definition(&mut CodeIdentities::new(direct), "choose")
    );
    assert_eq!(loaded, loaded_identity(&format!("\n\n{text}")));
    assert_ne!(loaded, loaded_identity(&text.replace("b: Float", "b: Int")));
}

#[test]
fn an_accepted_mark_in_a_union_is_part_of_conversion_identity() {
    let text = "type Tag = distinct Int
fn choose(x: Tag | Float): Any { x }
choose";
    let loaded = loaded_identity(text);
    let direct = program_of(text, 5, true);
    assert_eq!(
        loaded,
        definition(&mut CodeIdentities::new(direct), "choose")
    );
    assert_eq!(loaded, loaded_identity(&format!("\n\n{text}")));
    assert_ne!(loaded, loaded_identity(&text.replace("Tag", "Other")));
}

#[test]
fn a_definition_checked_by_the_engine_has_its_in_place_identity() {
    let checked = gcsl2::check_definitions(
        &mut SourceMap::new(),
        Arc::new(MemoryHost::new().with_file("/project/mod.gcsl", LINKED)),
        &Options::new(),
        &Sequential,
        Path::new("/project"),
    )
    .unwrap();
    assert_eq!((checked.checked, checked.not_alone), (2, 0));
    assert!(checked.diagnostics.is_empty(), "{:?}", checked.diagnostics);
    let direct = program_of(LINKED, 5, true);
    assert_eq!(
        loaded_identity(LINKED),
        definition(&mut CodeIdentities::new(direct), "total")
    );
    let changed = LINKED.replace("double(n) + 3", "double(n) + 4");
    assert_ne!(loaded_identity(LINKED), loaded_identity(&changed));
}

/// A definition that calls a method of a file of the prelude loaded by
/// need, `objects.gcsl`'s `has`, has one identity whether or not the
/// program loads `iterable.gcsl` too, which comes before it and so changes
/// the numbers of its file and of what is made of it.
#[test]
fn a_definition_s_identity_does_not_depend_on_which_files_load_by_need() {
    const CALLS_HAS: &str = "fn probe(o: Object): Bool { o.has(\"a\") }\nprobe";
    let with_iterable = format!("fn other(): List<Int> {{ [3, 1].reverse() }}\n{CALLS_HAS}");
    assert_eq!(loaded_identity(CALLS_HAS), loaded_identity(&with_iterable));
}

#[test]
fn a_definition_has_one_identity_in_independent_processes() {
    const PROBE: &str = "GCSL2_TEST_CODE_IDENTITY";
    if let Some(variant) = std::env::var_os(PROBE) {
        let text = if variant == "edited" {
            format!("# A comment\nfn unrelated(): String {{ \"new\" }}\n{LINKED}")
        } else {
            LINKED.to_owned()
        };
        println!("definition identity {:?}", loaded_identity(&text));
        return;
    }
    let run = |variant: &str| {
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "a_definition_has_one_identity_in_independent_processes",
                "--nocapture",
            ])
            .env(PROBE, variant)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .find_map(|line| line.strip_prefix("definition identity "))
            .expect("the child reports the definition's identity")
            .to_owned()
    };
    assert_eq!(run("original"), run("edited"));
}

const BASE: &str = "\
let n = 10
fn g(x: Int): Int { x * 2 }
fn f(y: Int): Int { g(y) + n + 1 }
f(1)
";

#[test]
fn a_definition_has_one_identity_in_every_build() {
    let first = identity(BASE, "f", 0);
    assert_eq!(identity(BASE, "f", 0), first);
    assert_eq!(identity(BASE, "f", 7), first, "with other file numbers");
    assert_ne!(identity(BASE, "g", 0), first);
}

#[test]
fn a_definition_keeps_its_identity_when_its_file_is_reordered_or_grows() {
    let first = identity(BASE, "f", 0);
    // A definition reads a binding as it is where the definition is
    // declared, so `n` stays before `f`.
    let reordered = "\
let other = [1, 2, 3]
let n = 10
fn unrelated(z: String): String { z + \"!\" }
fn f(y: Int): Int { g(y) + n + 1 }
let more = other[0]
fn g(x: Int): Int { x * 2 }
f(1) + more
";
    assert_eq!(identity(reordered, "f", 3), first);
}

#[test]
fn a_definition_keeps_its_identity_whatever_its_comments_and_spacing() {
    let first = identity(BASE, "f", 0);
    let spaced = "\
# The number.
let n = 10   # ten

# Doubles.
fn g(x: Int): Int {
    x * 2
}

fn f(y: Int): Int {
    # Adds.
    g(y) + n + 1
}

f(1)
";
    assert_eq!(identity(spaced, "f", 0), first);
}

#[test]
fn the_properties_put_on_a_definition_are_not_part_of_any_identity() {
    // Every definition, the kinds' and their definitions' bodies too, has
    // one identity whatever is put on them, or if nothing is.
    let program_with = |put: &str| {
        format!(
            "property timeout(seconds: Int)\ndefkind test<R>(_name: String, body: Thunk<R>): R {{ body() }}\n{put} test boots() {{ 1 }}\n{put} fn f(n: Int): Int {{ n + 1 }}\nfn g(): Int {{ f(2) + test@boots() }}\ng"
        )
    };
    let identities = |put: &str| CodeIdentities::new(program(&program_with(put), 0)).definitions();
    let thirty = identities("#[timeout(30)]");
    assert!(thirty.len() >= 4, "{thirty:?}");
    assert_eq!(thirty, identities("#[timeout(60)]"));
    assert_eq!(thirty, identities(""));
}

#[test]
fn a_definition_changes_its_identity_with_what_it_does() {
    let first = identity(BASE, "f", 0);
    let changed = [
        // A literal.
        ("fn f(y: Int): Int { g(y) + n + 2 }", "f"),
        // An operator.
        ("fn f(y: Int): Int { g(y) + n - 1 }", "f"),
        // An argument it passes.
        ("fn f(y: Int): Int { g(y + 0) + n + 1 }", "f"),
    ];
    for (line, name) in changed {
        let text = BASE.replace("fn f(y: Int): Int { g(y) + n + 1 }", line);
        assert_ne!(identity(&text, name, 0), first, "{line}");
    }
    // A definition it calls.
    let callee = BASE.replace("x * 2", "x * 3");
    assert_ne!(identity(&callee, "f", 0), first, "the definition it calls");
    // A value it captures.
    let captured = BASE.replace("let n = 10", "let n = 11");
    assert_ne!(identity(&captured, "f", 0), first, "the value it captures");
    // A parameter's name changes nothing it does, but its position does.
    let renamed = BASE.replace(
        "fn f(y: Int): Int { g(y) + n + 1 }",
        "fn f(z: Int): Int { g(z) + n + 1 }",
    );
    assert_eq!(identity(&renamed, "f", 0), first, "a parameter renamed");
}

#[test]
fn a_definitions_identity_includes_the_abort_and_its_reason() {
    let of = |body| identity(&format!("fn f(): Int {{ {body} }}\nf"), "f", 0);
    let first = of(r#"abort Error::Message{ "one" }"#);
    assert_ne!(first, of(r#"abort Error::Message{ "two" }"#));
    assert_ne!(first, of(r#"throw Error::Message{ "one" }"#));
}

const NESTED: &str = "\
fn h(xs: List<Int>): Int {
    let doubled = for x in xs { x * 2 }
    let first = try doubled[0] catch 0
    let picked = match first {
        0 => 1
        else => first
    }
    let add = (a: Int) => a + picked
    add(1)
}
h([1, 2])
";

#[test]
fn a_definition_changes_its_identity_with_what_its_nested_code_does() {
    // A loop's body, a `try`'s `catch`, an arm of a `match`, and a lambda's
    // body are bodies or nodes of their own inside the definition.
    let first = identity(NESTED, "h", 0);
    assert_eq!(identity(NESTED, "h", 4), first);
    for (from, to) in [
        ("x * 2", "x * 3"),
        ("catch 0", "catch 5"),
        ("0 => 1", "0 => 2"),
        ("a + picked", "a - picked"),
    ] {
        let changed = NESTED.replace(from, to);
        assert_ne!(identity(&changed, "h", 0), first, "{from} to {to}");
    }
}

#[test]
fn definitions_that_call_each_other_have_the_same_identities_whichever_is_found_first() {
    // Declared in one order and in the other, so that each is found first
    // in one of the two: `definitions` finds them in the order declared.
    let even = "fn even(n: Int): Bool { if n == 0 { true } else { odd(n - 1) } }";
    let odd = "fn odd(n: Int): Bool { if n == 0 { false } else { even(n - 1) } }";
    let found = [
        format!("{even}\n{odd}\n[even(10), odd(7)]"),
        format!("{odd}\n{even}\n[even(10), odd(7)]"),
    ]
    .map(|text| {
        let mut identities = CodeIdentities::new(program(&text, 0));
        ["even", "odd"].map(|name| definition(&mut identities, name))
    });
    assert_eq!(found[0], found[1]);
    assert_ne!(found[0][0], found[0][1]);
    // And a definition that calls itself.
    let fact = "fn fact(n: Int): Int { if n <= 1 { 1 } else { n * fact(n - 1) } }\nfact(5)";
    assert_eq!(identity(fact, "fact", 0), identity(fact, "fact", 2));
}

/// Bindings in which each call of the ordered `identity:tick` gives the
/// next number, and the unordered `identity:relay` gives back its argument.
fn ticking() -> Bindings {
    let next = Arc::new(AtomicUsize::new(0));
    let mut bindings = Bindings::new();
    bindings.operation("identity:tick", move |_: &OperationCall<'_>| {
        let next = next.fetch_add(1, Ordering::Relaxed);
        Answer::Value(Value::Int(i64::try_from(next).unwrap().into()))
    });
    bindings.operation("identity:relay", |call: &OperationCall<'_>| {
        Answer::Handle(call.args()[0].clone())
    });
    bindings
}

#[test]
fn values_made_by_ordered_code_alike_are_not_the_same() {
    // Each `next()` runs the same code with the same inputs, and reads a
    // different number: neither the unordered call nor `==` may take one
    // for the other.
    let program = load_values(
        "extern fn tick() -> Int\nextern fn relay(n: Int): Int\n\
        fn next() -> Int { tick() }\nfn later() -> (): Int { let n = tick()\n() => n }\n\
        let a = next()\nlet b = next()\nlet f = later()\nlet g = later()\n\
        [relay(a), relay(b), f == g, f(), g()]",
        ticking(),
    );
    let root = request(&program, Want::Complete(program.root()));
    let View::List(items) = root.view().unwrap() else {
        panic!("a list")
    };
    let shown: Vec<String> = items
        .iter()
        .map(|item| format!("{:?}", item.view().unwrap()))
        .collect();
    assert_eq!(
        shown,
        ["Int(0)", "Int(1)", "Bool(false)", "Int(2)", "Int(3)"]
    );
}

#[test]
fn an_operations_parameter_names_do_not_change_identity() {
    // The names are kept for what a host is told about a call, as the
    // parameter of `Error::InvalidArgument`, and not encoded.
    let with = |name: &str| {
        identity(
            &format!("extern fn read({name}: Int): Int\nfn f(): Int {{ read(1) }}\nf"),
            "f",
            0,
        )
    };
    assert_eq!(with("n"), with("count"));
}

#[test]
fn a_lambda_or_definition_checked_at_each_call_is_ordered_as_its_instance_is() {
    // The value of such a lambda, or of a definition with type parameters,
    // has a body that never runs; a call runs the instance for its types,
    // which must say it is ordered, or the unordered `relay` would take
    // one result for the other.
    for (text, expected) in [
        (
            "extern fn tick() -> Int\nextern fn relay(n: Int): Int\n\
            let add = (x) => x + tick()\n\
            let a = add(1)\nlet b = add(1)\n[relay(a), relay(b), a == b]",
            vec!["Int(1) false", "Int(2) false", "Bool(false) false"],
        ),
        (
            "extern fn tick() -> Int\nextern fn relay(n: Int): Int\n\
            let add = (x) => x + tick()\n\
            fn twice(f: (Int) -> Int): List<Int> { [f(1), f(1)] }\n\
            let both = twice(add)\n[relay(both[0]), relay(both[1])]",
            vec!["Int(1) false", "Int(2) false"],
        ),
        (
            "extern fn tick() -> Int\nextern fn relay(n: Int): Int\n\
            fn first<T>(_x: T, n: Int) -> Int { n + tick() }\n\
            let a = first(\"a\", 1)\nlet b = first(\"a\", 1)\n\
            let g = first<String>\nlet c = g(\"a\", 1)\n\
            [relay(a), relay(b), relay(c)]",
            vec!["Int(1) false", "Int(2) false", "Int(3) false"],
        ),
    ] {
        let program = load_values(text, ticking());
        let root = request(&program, Want::Complete(program.root()));
        let View::List(items) = root.view().unwrap() else {
            panic!("a list")
        };
        let shown: Vec<String> = items
            .iter()
            .map(|item| {
                let portable = item.identity().is_portable();
                format!("{:?} {portable}", item.view().unwrap())
            })
            .collect();
        assert_eq!(shown, expected, "{text}");
    }
}

/// Each field of the root of a file, and the root, by its identity in hex
/// and whether it is portable, after computing it in full.
fn value_identities(text: &str) -> Vec<String> {
    let mut bindings = Bindings::new();
    bindings.operation("identity:read", |call: &OperationCall<'_>| {
        Answer::Handle(call.args()[0].clone())
    });
    let next = Arc::new(AtomicUsize::new(0));
    bindings.operation("identity:tick", move |_: &OperationCall<'_>| {
        let next = next.fetch_add(1, Ordering::Relaxed);
        Answer::Value(Value::Int(i64::try_from(next).unwrap().into()))
    });
    let hosted = text.contains("extern");
    let program = load_values(text, if hosted { bindings } else { Bindings::new() });
    let root = request(&program, Want::Complete(program.root()));
    let View::Object(fields) = root.view().unwrap() else {
        panic!("an object")
    };
    let show = |name: &str, identity: Identity| {
        let hex: String = identity
            .as_bytes()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        format!("{name} {hex} {}", identity.is_portable())
    };
    fields
        .iter()
        .map(|(key, value)| show(key.as_name().unwrap(), value.identity()))
        .chain([show("root", root.identity())])
        .collect()
}

const PURE: &str = "fn double(n: Int): Int { n * 2 }\n\
    { doubled = double(21); list = [1 + 2, double(4)]; text = \"a{double(2)}\" }";

const HOSTED: &str = "extern fn read(n: Int): Int\nextern fn tick() -> Int\n\
    fn double(n: Int): Int { n * 2 }\nfn later(): Int { read(1) }\n\
    let ticked = tick()\n\
    { doubled = double(21); answered = read(5); through = later(); ordered = ticked }";

#[test]
fn a_values_identity_is_the_same_in_another_process_unless_a_host_or_order_made_it() {
    const PROBE: &str = "GCSL2_TEST_VALUE_IDENTITY";
    if std::env::var_os(PROBE).is_some() {
        for line in value_identities(PURE)
            .iter()
            .chain(&value_identities(HOSTED))
        {
            println!("value identity {line}");
        }
        return;
    }
    let run = || {
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "a_values_identity_is_the_same_in_another_process_unless_a_host_or_order_made_it",
                "--nocapture",
            ])
            .env(PROBE, "1")
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .filter_map(|line| line.strip_prefix("value identity "))
            .map(|line| {
                let mut parts = line.split(' ');
                let name = parts.next().unwrap().to_owned();
                let hex = parts.next().unwrap().to_owned();
                (name, hex, parts.next() == Some("true"))
            })
            .collect::<Vec<_>>()
    };
    let (first, second) = (run(), run());
    // The pure file's three fields and its root, then the hosted file's
    // four and its root. Of the hosted file's, only `doubled` is portable:
    // a value made by code a host answers, or by ordered code, is local,
    // and so is the root of a file with either.
    assert_eq!(first.len(), 9);
    assert_eq!(first[4].0, "doubled");
    for (index, (a, b)) in first.iter().zip(&second).enumerate() {
        let expected = index < 5;
        assert_eq!(a.2, expected, "{a:?}");
        assert_eq!(a.0, b.0);
        assert_eq!(a.1 == b.1, expected, "{a:?} against {b:?}");
    }
}

#[test]
fn a_value_made_by_code_a_host_answers_is_local_to_its_load() {
    // Two loads in one process: the same portable identities, and local
    // ones of their own.
    let (first, second) = (value_identities(HOSTED), value_identities(HOSTED));
    for (a, b) in first.iter().zip(&second) {
        let portable = a.ends_with("true");
        assert_eq!(a == b, portable, "{a} against {b}");
    }
    assert_eq!(
        first.iter().filter(|line| line.ends_with("true")).count(),
        1
    );
}

/// The identity of each value of a list of 200 values that each read the
/// one before: deeper than the kept recipes go before they are hashed.
fn chain_identities(compute: impl Fn(&gcsl2::Program, &Handle)) -> Vec<Identity> {
    let program = load_values(
        "fn build(n: Int): List<Int> { let mut acc = 0\nlet mut xs = []\n\
        for i in 0..n { acc += i\nxs += [acc] }\nxs }\nvalues = build(200)",
        Bindings::new(),
    );
    let root = request(&program, Want::Look(program.root()));
    let View::Object(fields) = root.view().unwrap() else {
        panic!("an object")
    };
    let values = request(&program, Want::Look(fields[1].1.clone()));
    compute(&program, &values);
    let View::List(items) = values.view().unwrap() else {
        panic!("a list")
    };
    items.iter().map(Handle::identity).collect()
}

#[test]
fn a_values_identity_is_the_same_however_and_whenever_it_is_found() {
    // Asked before anything is computed, from the recipes waiting to be.
    let before = chain_identities(|_, _| {});
    // Asked after everything is computed, from kept recipes, and from
    // fingerprints found as chains grew too deep.
    let after = chain_identities(|program, values| {
        request(program, Want::Complete(values.clone()));
    });
    // Computed, and asked, on eight threads at once.
    let threads = chain_identities(|program, values| {
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    request(program, Want::Complete(values.clone()));
                    let View::List(items) = values.view().unwrap() else {
                        panic!("a list")
                    };
                    for item in items.iter().rev() {
                        item.identity();
                    }
                });
            }
        });
    });
    assert_eq!(before.len(), 200);
    assert!(before.iter().all(Identity::is_portable));
    assert_eq!(before, after);
    assert_eq!(before, threads);
}
