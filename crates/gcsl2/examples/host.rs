//! Measures the public embedding API on wide objects, calls sharing a
//! dependency list and many pending operations. Run with an optimized build, e.g.
//!
//! ```text
//! cargo run --release -p gcsl2 --example host -- 8000 1600 3
//! ```
//!
//! Arguments are the number of fields/dependencies, calls and repetitions.
//! Each row is one sample. Loading, source generation and verification
//! of the computed values are outside the measured sections.

use std::fmt::Write;
use std::hint::black_box;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use gcsl2::{
    Answer, Bindings, Key, Load, MemoryHost, Need, Operation, OperationCall, Options, Program,
    Sequential, Stop, Value, View, Want,
};

fn main() {
    let mut args = std::env::args().skip(1);
    let mut count = |default| {
        args.next()
            .map_or(default, |s| s.parse::<usize>().expect("a count"))
    };
    let fields = count(8000);
    let calls = count(1600);
    let repeat = count(3);
    assert!(
        fields > 0 && calls > 0 && repeat > 0 && args.next().is_none(),
        "usage: host [FIELDS [CALLS [REPEAT]]] (positive counts)"
    );
    objects(fields, repeat);
    for _ in 0..repeat {
        shared_arguments(fields, calls);
        pending(calls, 1);
        pending(calls, calls);
    }
}

fn program(bindings: Bindings, text: &str) -> Program {
    let loaded = Program::load_text(
        Load {
            files: Arc::new(MemoryHost::new()),
            options: Options::new(),
            module_name: Some("bench"),
            jobs: &Sequential,
            bindings,
        },
        "input.gcsls",
        text,
    );
    assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
    loaded.program.unwrap()
}

fn objects(count: usize, repeat: usize) {
    let names: Vec<_> = (0..count).map(|i| format!("field{i:06}")).collect();
    let input: Vec<_> = names
        .iter()
        .map(|name| (Key::from(name.as_str()), Value::None))
        .collect();
    let mut source = String::new();
    for (i, name) in names.iter().enumerate() {
        writeln!(source, "{name} = {i}").unwrap();
    }
    let p = program(Bindings::new(), &source);
    let Stop::Finished(Ok(root)) = p.request(Want::Complete(p.root())).run() else {
        panic!("the record must be complete");
    };
    for _ in 0..repeat {
        let fields = input.clone();
        let start = Instant::now();
        let Value::Object(object) = Value::object(fields) else {
            unreachable!()
        };
        let built = start.elapsed();
        let start = Instant::now();
        for name in &names {
            assert!(matches!(black_box(object.get(name)), Some(Value::None)));
        }
        let read = start.elapsed();
        let start = Instant::now();
        let Some(View::Object(view)) = root.view() else {
            panic!("object view")
        };
        let viewed = start.elapsed();
        assert_eq!(view.len(), count);
        for (i, (key, handle)) in view.iter().enumerate() {
            assert!(key.is(&names[i]));
            assert!(matches!(handle.view(), Some(View::Int(n)) if n.to_i64() == Some(i as i64)));
        }
        println!("fields={count} build={built:?} read={read:?} view={viewed:?}");
    }
}

struct Compile(Arc<AtomicUsize>);

impl Operation for Compile {
    fn needs(&self) -> &[Need] {
        &[Need::Complete, Need::Complete]
    }

    fn call(&self, call: &OperationCall<'_>) -> Answer {
        self.0.fetch_add(1, Ordering::Relaxed);
        for arg in call.args() {
            black_box(arg.identity());
            black_box(arg.contents_identity().expect("a complete argument"));
        }
        Answer::Value(Value::from(true))
    }
}

fn shared_arguments(deps: usize, count: usize) {
    let mut bindings = Bindings::new();
    let calls = Arc::new(AtomicUsize::new(0));
    bindings.operation("bench:compile", Compile(calls.clone()));
    let p = program(
        bindings,
        &format!(
            r#"extern fn compile(id: Int, deps: List<String>): Bool
               let common = for d in 0..{deps} {{ "pkg-{{d}}" }}
               for i in 0..{count} {{ compile(i, common) }}"#
        ),
    );
    let start = Instant::now();
    let Stop::Finished(Ok(root)) = p.request(Want::Complete(p.root())).run() else {
        panic!("the build must finish")
    };
    let elapsed = start.elapsed();
    assert_eq!(calls.load(Ordering::Relaxed), count);
    let Some(View::List(items)) = root.view() else {
        panic!("expected build results")
    };
    assert_eq!(items.len(), count);
    assert!(
        items
            .iter()
            .all(|item| matches!(item.view(), Some(View::Bool(true))))
    );
    println!("deps={deps} calls={count} shared={elapsed:?}");
}

fn pending(count: usize, batch: usize) {
    let mut bindings = Bindings::new();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let later = calls.clone();
    bindings.function("bench:read", move |call: &OperationCall<'_>, i: i64| {
        let (pending, fulfil) = call.pending();
        later.lock().unwrap().push((i, fulfil));
        Answer::Pending(pending)
    });
    let p = program(
        bindings,
        &format!("extern fn read(i: Int): Int\nfor i in 0..{count} {{ read(i) }}"),
    );
    let mut request = p.request(Want::Complete(p.root()));
    let start = Instant::now();
    let Stop::Waiting(demands) = request.run() else {
        panic!("expected pending calls")
    };
    let issue = start.elapsed();
    assert_eq!(demands.len(), count);
    let mut reported = demands.len();
    let pending = std::mem::take(&mut *calls.lock().unwrap());
    assert_eq!(pending.len(), count);
    let start = Instant::now();
    for (j, (i, fulfil)) in pending.into_iter().enumerate() {
        fulfil.value(Value::Int(i.into()));
        if j + 1 < count && (j + 1).is_multiple_of(batch) {
            let Stop::Waiting(more) = request.run() else {
                panic!("remaining calls")
            };
            assert_eq!(more.len(), count - j - 1);
            reported += more.len();
        }
    }
    let answers = start.elapsed();
    let start = Instant::now();
    let Stop::Finished(Ok(value)) = request.run() else {
        panic!("all calls settled")
    };
    let finish = start.elapsed();
    let Some(View::List(items)) = value.view() else {
        panic!("list of answers")
    };
    assert_eq!(items.len(), count);
    for (i, item) in items.iter().enumerate() {
        assert!(matches!(item.view(), Some(View::Int(n)) if n.to_i64() == Some(i as i64)));
    }
    println!(
        "calls={count} batch={batch} demands={reported} issue={issue:?} answers={answers:?} finish={finish:?}"
    );
}
