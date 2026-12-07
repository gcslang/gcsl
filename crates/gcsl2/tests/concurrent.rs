//! Requests running at once on several threads, while host threads answer
//! their calls: answers race the strands that wait for them.
//!
//! Each round loads a fresh program. Eight request threads compute shared
//! values, call an ordered callable each on a main line of its own, abandon
//! requests and take their work up in new ones, and ask what values depend
//! on, all at once. Three host threads answer the unordered calls after a
//! short delay. The ordered callback makes a request of its own. A round
//! that does not finish in time fails, rather than hangs.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

use gcsl2::{
    Bindings, Fulfil, Handle, Load, MemoryHost, OperationCall, Options, Pending, Program,
    Sequential, Stop, Value, View, Want,
};

const THREADS: usize = 8;
const ROUNDS: usize = 12;
const LIMIT: Duration = Duration::from_secs(30);
const TEXT: &str = "extern fn fetch(n: Int): Int
extern fn log(n: Int) -> {}
fn work(n: Int): Int { fetch(n) + fetch(n + 100) }
fn record(n: Int) -> Int { log(n); log(n + 1); work(n) }
pure = [1, 2, 3].len()
shared = [work(1), work(2), work(3), work(4)]
more = [work(2), work(5), work(6)]
recorder = record";

/// What a round's host saw.
#[derive(Default)]
struct Seen {
    /// How many times each `fetch` was issued, by its argument.
    fetched: HashMap<i64, usize>,
    /// Each `log`: its main line, its number on it, and its argument.
    logged: Vec<(gcsl2::LineId, u64, i64)>,
    /// What each request made inside a `log` callback gave.
    nested: Vec<String>,
}

fn work(n: i64) -> i64 {
    n * 10 + (n + 100) * 10
}

fn shown(handle: &Handle) -> String {
    use gcsl2::FromGcsl;
    Value::from_gcsl(handle).unwrap().to_string()
}

/// Runs `request` to its end, waiting on each stop for one of the calls it
/// reports to be settled.
fn drive(program: &Program, want: Want) -> Handle {
    let mut request = program.request(want);
    loop {
        match request.run() {
            Stop::Finished(result) => return result.unwrap(),
            Stop::Waiting(demands) => {
                assert!(!demands.is_empty());
                let (wake, wait) = mpsc::channel();
                for demand in &demands {
                    let wake = wake.clone();
                    demand.on_settled(move || {
                        let _ = wake.send(());
                    });
                }
                wait.recv_timeout(LIMIT)
                    .expect("a host thread answers a call");
            }
        }
    }
}

fn field(fields: &[(gcsl2::Key, Handle)], name: &str) -> Handle {
    fields
        .iter()
        .find(|(key, _)| key.is(name))
        .unwrap()
        .1
        .clone()
}

fn round() {
    let seen = Arc::new(Mutex::new(Seen::default()));
    // A handle the `log` binding keeps would keep the program, and so the
    // binding, alive: it is taken out once the requests are done.
    let pure: Arc<Mutex<Option<Handle>>> = Arc::default();
    let (answers, pending) = mpsc::channel::<(i64, Fulfil)>();
    let mut bindings = Bindings::new();
    // Held by the binding, so by the program: once the program is dropped,
    // this is the only holder left.
    let canary = Arc::new(());
    let held = canary.clone();
    let fetched = seen.clone();
    bindings.function(
        "test:fetch",
        move |call: &OperationCall<'_>, n: i64| -> Pending {
            let _ = &held;
            *fetched.lock().unwrap().fetched.entry(n).or_default() += 1;
            let (pending, fulfil) = call.pending();
            answers.send((n, fulfil)).unwrap();
            pending
        },
    );
    let logged = seen.clone();
    let nested = pure.clone();
    bindings.function("test:log", move |call: &OperationCall<'_>, n: i64| {
        let order = call.order().expect("`log` is ordered");
        logged
            .lock()
            .unwrap()
            .logged
            .push((order.line, order.number, n));
        // A request of the callback's own, into a value nothing else runs.
        let pure = nested.lock().unwrap().clone().unwrap();
        let value = drive(call.program(), Want::Complete(pure));
        logged.lock().unwrap().nested.push(shown(&value));
    });
    let loaded = Program::load_text(
        Load {
            files: Arc::new(MemoryHost::new()),
            options: Options::new(),
            module_name: Some("test"),
            jobs: &Sequential,
            bindings,
        },
        "concurrent.gcsls",
        TEXT,
    );
    assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
    let program = loaded.program.unwrap();

    // Host threads answer in whatever order they take the calls, each
    // after a delay of its own.
    let pending = Arc::new(Mutex::new(pending));
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let hosts: Vec<_> = (0..3)
        .map(|_| {
            let (pending, stop) = (pending.clone(), stop.clone());
            thread::spawn(move || {
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    let next = pending
                        .lock()
                        .unwrap()
                        .recv_timeout(Duration::from_millis(10));
                    let Ok((n, fulfil)) = next else { continue };
                    thread::sleep(Duration::from_micros((n as u64 * 37) % 200));
                    fulfil.value(Value::Int((n * 10).into()));
                }
            })
        })
        .collect();

    let root = drive(&program, Want::Look(program.root()));
    let Some(View::Object(fields)) = root.view() else {
        panic!("the program's fields")
    };
    *pure.lock().unwrap() = Some(field(&fields, "pure"));
    let shared = field(&fields, "shared");
    let more = field(&fields, "more");
    let callable = drive(&program, Want::Look(field(&fields, "recorder")));
    let Some(View::Callable(recorder)) = callable.view() else {
        panic!("a callable")
    };

    let (done, finished) = mpsc::channel();
    let mut requesters = Vec::new();
    for thread_index in 0..THREADS {
        let (program, shared, more, recorder, done) = (
            program.clone(),
            shared.clone(),
            more.clone(),
            recorder.clone(),
            done.clone(),
        );
        requesters.push(thread::spawn(move || {
            let mut called = Vec::new();
            for step in 0..3 {
                match (thread_index + step) % 3 {
                    0 => {
                        let list = drive(&program, Want::Complete(shared.clone()));
                        assert_eq!(
                            shown(&list),
                            format!("[{}, {}, {}, {}]", work(1), work(2), work(3), work(4))
                        );
                    }
                    1 => {
                        let n = (thread_index * 10 + step) as i64 + 1000;
                        let arg = program.handle(Value::Int(n.into())).unwrap();
                        let result = drive(
                            &program,
                            Want::Call {
                                callable: recorder.clone(),
                                args: vec![arg],
                            },
                        );
                        assert_eq!(shown(&result), work(n).to_string());
                        called.push(n);
                    }
                    _ => {
                        // Started and abandoned, then taken up by another.
                        let mut abandoned = program.request(Want::Complete(more.clone()));
                        let _ = abandoned.run();
                        drop(abandoned);
                        let _ = more.depends_on();
                        let list = drive(&program, Want::Complete(more.clone()));
                        assert_eq!(
                            shown(&list),
                            format!("[{}, {}, {}]", work(2), work(5), work(6))
                        );
                    }
                }
                let _ = shared.depends_on();
            }
            done.send(called).unwrap();
        }));
    }
    drop(done);
    let mut called = Vec::new();
    for _ in 0..THREADS {
        called.extend(
            finished
                .recv_timeout(LIMIT)
                .expect("every request thread finishes: none is deadlocked"),
        );
    }
    for requester in requesters {
        requester.join().unwrap();
    }
    pure.lock().unwrap().take();
    drop(program);
    drop((root, fields, shared, more, callable, recorder));
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    for host in hosts {
        host.join().unwrap();
    }
    // Every request has ended, so nothing keeps the program.
    assert_eq!(Arc::strong_count(&canary), 1, "the program was not freed");

    let seen = seen.lock().unwrap();
    // Each unordered call is issued once, however many requests need it.
    assert!(
        seen.fetched.values().all(|count| *count == 1),
        "{:?}",
        seen.fetched
    );
    // Each call of `record` logs on a main line of its own, in the order
    // written.
    let mut lines: HashMap<gcsl2::LineId, Vec<(u64, i64)>> = HashMap::new();
    for (line, number, n) in &seen.logged {
        lines.entry(*line).or_default().push((*number, *n));
    }
    assert_eq!(lines.len(), called.len());
    for logs in lines.values_mut() {
        logs.sort();
        let n = logs[0].1;
        assert_eq!(*logs, [(0, n), (1, n + 1)]);
        assert!(called.contains(&n));
    }
    assert_eq!(seen.nested.len(), 2 * called.len());
    assert!(seen.nested.iter().all(|value| value == "3"));
}

#[test]
fn requests_and_host_answers_race_on_many_threads() {
    for _ in 0..ROUNDS {
        round();
    }
}
