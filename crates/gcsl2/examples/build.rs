//! Measures a program shaped like a build: a few hundred unordered host
//! operations over values computed from a large program, with the host
//! asking for the identity of every argument it is given, as a cache key
//! would, and of every result.
//!
//! ```text
//! build TARGETS    runs a build of TARGETS targets, on one thread
//! ```
//!
//! It prints the time the request took and the number of calls. Run it
//! with an optimized build, with `--cfg gcsl2_uncounted` in `RUSTFLAGS`,
//! as for the `scale` example.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use gcsl2::{
    Answer, Bindings, Load, MemoryHost, Need, Operation, OperationCall, Options, Program,
    Sequential, Stop, Value, View, Want,
};

/// The program: each target's source is a string built in a loop, and its
/// dependencies a list of other targets' names; `compile` is a host
/// operation, unordered, given both in full.
fn text(targets: usize) -> String {
    format!(
        "extern fn compile(name: String, source: String, deps: List<String>): String
fn source(i: Int): String {{
    let mut text = \"\"
    for j in 0..1000 {{ text := \"{{text}}{{(j * i) % 7}}\" }}
    text
}}
fn deps(i: Int): List<String> {{ for d in 0..(i % 5) {{ \"t{{(i + d * 37) % {targets}}}\" }} }}
fn target(i: Int): String {{ compile(\"t{{i}}\", source(i), deps(i)) }}
built = for i in 0..{targets} {{ target(i) }}"
    )
}

/// The host's `compile`, which asks for the identities of its arguments,
/// as a cache would key on them, and gives a short answer.
struct Compile {
    calls: Arc<AtomicUsize>,
}

impl Operation for Compile {
    fn call(&self, call: &OperationCall<'_>) -> Answer {
        self.calls.fetch_add(1, Ordering::Relaxed);
        let mut key = Vec::new();
        for arg in call.args() {
            key.extend_from_slice(arg.identity().as_bytes());
            if let Some(contents) = arg.contents_identity() {
                key.extend_from_slice(contents.as_bytes());
            }
        }
        Answer::Value(Value::String(format!("object {}", key.len()).into()))
    }

    fn needs(&self) -> &[Need] {
        &[Need::Complete, Need::Complete, Need::Complete]
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let targets: usize = match &args[..] {
        [targets] => targets.parse().expect("a number of targets"),
        _ => {
            eprintln!("usage: build TARGETS");
            std::process::exit(2)
        }
    };
    let calls = Arc::new(AtomicUsize::new(0));
    let mut bindings = Bindings::new();
    bindings.operation(
        "build:compile",
        Compile {
            calls: calls.clone(),
        },
    );
    let loaded = Program::load_text(
        Load {
            files: Arc::new(MemoryHost::new()),
            options: Options::new(),
            module_name: Some("build"),
            jobs: &Sequential,
            bindings,
        },
        "build.gcsls",
        &text(targets),
    );
    assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
    let program = loaded.program.expect("the build checks");
    let start = Instant::now();
    let Stop::Finished(Ok(root)) = program.request(Want::Complete(program.root())).run() else {
        panic!("the build finishes at once")
    };
    // The host keeps the identity of every result.
    let Some(View::Object(fields)) = root.view() else {
        panic!("the build's fields")
    };
    let built = &fields.iter().find(|(key, _)| key.is("built")).unwrap().1;
    let Some(View::List(built)) = built.view() else {
        panic!("the built targets")
    };
    let mut kept = 0;
    for result in &built {
        kept += result.identity().as_bytes().len();
        kept += result
            .contents_identity()
            .map_or(0, |id| id.as_bytes().len());
    }
    let took = start.elapsed();
    eprintln!("evaluate: {:.3} ms", took.as_secs_f64() * 1e3);
    println!(
        "build: {targets} targets, {} calls, {} results, {kept} identity bytes",
        calls.load(Ordering::Relaxed),
        built.len()
    );
}
