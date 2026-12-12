//! Purity is inferred from checked code and its linked dependencies.

use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier};

use gcsl2::{
    Bindings, Handle, Jobs, Load, MemoryHost, Options, Program, Sequential, Stop, View, Want,
};

fn look(program: &Program, handle: Handle) -> View {
    let Stop::Finished(Ok(handle)) = program.request(Want::Look(handle)).run() else {
        panic!("this request only inspects a value");
    };
    handle.view().expect("the value was inspected")
}

fn flags(program: &Program) -> Vec<bool> {
    let View::List(functions) = look(program, program.root()) else {
        panic!("a list of callables")
    };
    functions
        .into_iter()
        .map(|function| {
            let View::Callable(callable) = look(program, function) else {
                panic!("a callable")
            };
            callable.is_pure().expect("the callable was inspected")
        })
        .collect()
}

const DEFS: &str = r#"
extern fn read(n: Int): Int
let fromHost = read(3)
fn pure(n: Int): Int { n + 1 }
fn impure(n: Int): Int { read(n) }
fn throughPure(): Int { pure(1) }
fn throughImpure(): Int { impure(1) }
fn readsGlobal(): Int { fromHost }
fn traced(): Int { debug(pure(1)) }
fn tracedImpure(): Int { debug(fromHost) }
fn invoke(f: (): Int): Int { f() }
fn usesPure(): Int { invoke(() => pure(4)) }
fn usesImpure(): Int { invoke(() => read(4)) }
fn apply(f: (Int): Int, n: Int): Int { f(n) }
fn appliesPure(): Int { apply(n => n + 1, 4) }
fn appliesImpure(): Int { apply(n => n + 1, read(4)) }
fn ignores(_n: Int): Int { 3 }
fn keepsLaziness(): Int { ignores(read(5)) }
fn defaulted(n: Int = read(6)): Int { n }
fn suppliesDefault(): Int { defaulted(n = 6) }
fn omitsDefault(): Int { defaulted() }
fn laterDefault(a: Int = read(6), b: Int = a): Int { b }
fn suppliesEarlierDefault(): Int { laterDefault(a = 6) }
fn returnsCallable(): (): Int { () => read(7) }
fn readsField(): Int { let o = { known = 1; unknown = read(10) }; o.known }
fn objectMethod(): Int { let o = { value = () => 1 }; o.value() }

type Mixed = trait { fn value(): Int }
impl Mixed for Int { fn value(): Int { this } }
impl Mixed for String { fn value(): Int { read(8) } }
fn mixed(x: Mixed): Int { x.value() }
fn method(): Int { (2).value() }

type AllPure = trait { fn size(): Int }
impl AllPure for Int { fn size(): Int { this } }
impl AllPure for String { fn size(): Int { 1 } }
fn allPure(x: AllPure): Int { x.size() }

fn optionalTest(test: ((Int): Bool)? = none): Bool { test is None or test(1) }
fn omitsOptionalCallable(): Bool { optionalTest() }

type Sized = trait { fn bigger(other: This): Bool }
impl Sized for Int { fn bigger(other: This): Bool { this > other } }
impl Sized for String { fn bigger(other: This): Bool { this.len() > other.len() } }
fn checksThis(x: Int | String): Bool { x.bigger(1) }
"#;

#[test]
fn follows_linked_calls_parameters_defaults_and_trait_dispatch() {
    let cases = [
        ("throughPure", true),
        ("throughImpure", false),
        ("readsGlobal", false),
        ("traced", true),
        ("tracedImpure", false),
        ("invoke", false),
        ("usesPure", true),
        ("usesImpure", false),
        ("appliesPure", true),
        ("appliesImpure", false),
        ("keepsLaziness", true),
        ("defaulted", false),
        ("suppliesDefault", true),
        ("omitsDefault", false),
        ("returnsCallable", true),
        ("mixed", false),
        ("method", true),
        ("allPure", true),
        ("readsField", true),
        ("objectMethod", true),
        ("suppliesEarlierDefault", true),
        // `none`, an optional callable's default, is never called.
        ("omitsOptionalCallable", true),
        // A method found while the program runs, whose `This` argument is
        // checked, fails for a value of the wrong type with no host.
        ("checksThis", true),
    ];
    let names = cases
        .iter()
        .map(|(name, _)| *name)
        .collect::<Vec<_>>()
        .join(", ");
    let text = format!("{DEFS}\n[{names}]");
    let loaded = Program::load_text(
        Load {
            files: Arc::new(MemoryHost::new()),
            options: Options::new(),
            module_name: None,
            jobs: &Sequential,
            bindings: Bindings::nothing(),
        },
        "purity.gcsls",
        &text,
    );
    assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
    let found = flags(&loaded.program.unwrap());
    assert_eq!(found.len(), cases.len());
    for (found, (name, expected)) in found.into_iter().zip(cases) {
        assert_eq!(found, expected, "{name}");
    }
}

#[test]
fn an_ordinary_operation_called_debug_still_needs_a_host() {
    let loaded = Program::load_text(
        Load {
            files: Arc::new(MemoryHost::new()),
            options: Options::new(),
            module_name: Some("prelude"),
            jobs: &Sequential,
            bindings: Bindings::nothing(),
        },
        "debug.gcsls",
        "extern fn debug(n: Int): Int\nfn f(): Int { debug(1) }\n[f]",
    );
    assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
    assert_eq!(flags(&loaded.program.unwrap()), [false]);
}

#[test]
fn a_primitive_and_its_prelude_method_are_pure() {
    let loaded = Program::load_text(
        Load {
            files: Arc::new(MemoryHost::new()),
            options: Options::new(),
            module_name: None,
            jobs: &Sequential,
            bindings: Bindings::nothing(),
        },
        "builtin.gcsls",
        r#"let extern "builtin" fn stringLength(text: String): Int
let extern "host" fn missing(): Int
let extern "host" fn fromHost(): List<Int>
fn count(text: String): Int { text.len() }
fn countWithoutReadingItems(): Int { [missing()].len() }
fn converted(): Int { let xs: List<Float> = [missing()]; xs.len() }
fn convertedHost(): Int { let xs: List<Float> = fromHost(); xs.len() }
fn contents(): List<Float> { [missing()] }
[stringLength, count, countWithoutReadingItems, converted, convertedHost, contents]"#,
    );
    assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
    assert_eq!(
        flags(&loaded.program.unwrap()),
        [true, true, true, true, false, false]
    );
}

#[test]
fn abort_only_needs_a_host_if_its_reason_does() {
    let loaded = Program::load_text(
        Load {
            files: Arc::new(MemoryHost::new()),
            options: Options::new(),
            module_name: None,
            jobs: &Sequential,
            bindings: Bindings::nothing(),
        },
        "abort.gcsls",
        r#"extern fn reason(): String
fn stop(): Int { abort "stopped" }
fn stopWithReason(): Int { abort reason() }
[stop, stopWithReason]"#,
    );
    assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
    assert_eq!(flags(&loaded.program.unwrap()), [true, false]);
}

#[test]
fn an_instance_from_another_fragment_uses_its_own_code() {
    let files = MemoryHost::new()
        .with_file("/project/mod.gcsl", "")
        .with_file("/project/lib/mod.gcsl", "twice = (a, b) => a + b + a")
        .with_file(
            "/project/main.gcsl",
            "import lib\nfn f(): Int { lib.twice(2, 3) }\nf",
        );
    let loaded = Program::load_file(
        Load {
            files: Arc::new(files),
            options: Options::new(),
            module_name: None,
            jobs: &Sequential,
            bindings: Bindings::nothing(),
        },
        Path::new("/project/main.gcsl"),
    )
    .unwrap();
    assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
    let program = loaded.program.unwrap();
    let View::Callable(callable) = look(&program, program.root()) else {
        panic!("a callable")
    };
    assert_eq!(callable.is_pure(), Some(true));
    assert!(callable.definition().is_some());
}

struct Twelve;

impl Jobs for Twelve {
    fn run(&self, count: usize, job: &(dyn Fn(usize) + Sync)) {
        let workers = count.min(12);
        let next = AtomicUsize::new(workers);
        std::thread::scope(|scope| {
            for first in 0..workers {
                let next = &next;
                scope.spawn(move || {
                    job(first);
                    loop {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        if index >= count {
                            break;
                        }
                        job(index);
                    }
                });
            }
        });
    }
}

#[test]
fn recursion_across_files_agrees_from_two_entries_and_on_twelve_threads() {
    let independent: String = (0..12)
        .map(|n| format!("fn independent{n}(): Int {{ {n} }}\n"))
        .collect();
    let host = Arc::new(MemoryHost::new().with_module("lib", "/lib")
        .with_file("/lib/mod.gcsl", "extern fn read(): Int\nfn a(n: Int): Int { if n == 0 { 0 } else { b(n - 1) } }\nfn x(n: Int): Int { if n == 0 { 0 } else { y(n - 1) } }")
        .with_file("/lib/other.gcsl", "fn b(n: Int): Int { if n == 0 { 0 } else { a(n - 1) } }\nfn y(n: Int): Int { if n == 0 { read() } else { x(n - 1) } }\nfn recursive(n: Int): Int { if n == 0 { 0 } else { recursive(n - 1) } }")
        .with_file("/lib/independent.gcsl", independent)
        .with_file("/a.gcsls", "import \"lib\"\n[lib.a, lib.b, lib.x, lib.y, lib.recursive]")
        .with_file("/b.gcsls", "import \"lib\"\n[lib.b, lib.a, lib.y, lib.x, lib.recursive]"));
    for (jobs, threads) in [(&Sequential as &dyn Jobs, 1), (&Twelve, 12)] {
        for path in ["/a.gcsls", "/b.gcsls"] {
            let loaded = Program::load_file(
                Load {
                    files: host.clone(),
                    options: Options::new(),
                    module_name: None,
                    jobs,
                    bindings: Bindings::nothing(),
                },
                Path::new(path),
            )
            .unwrap();
            assert!(
                loaded.diagnostics.is_empty(),
                "{path}: {:?}",
                loaded.diagnostics
            );
            let program = loaded.program.unwrap();
            let start = Barrier::new(threads);
            std::thread::scope(|scope| {
                for _ in 0..threads {
                    scope.spawn(|| {
                        start.wait();
                        assert_eq!(flags(&program), [true, true, false, false, true], "{path}");
                    });
                }
            });
        }
    }
}
