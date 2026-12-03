//! Independent requests into one cold program, with a host on other threads.

use std::sync::{Arc, Barrier, mpsc};
use std::thread;
use std::time::Duration;

use gcsl2::{
    Answer, Bindings, CallId, Demand, Diagnostic, FromGcsl, Fulfil, Handle, Load, MemoryHost,
    OperationCall, Options, Program, Request, Sequential, Span, Stop, Value, View, Want,
};

const THREADS: usize = 8;
const LIMIT: Duration = Duration::from_secs(5);
const TEXT: &str = "type Error::Rejected = { number: Int }
extern fn ready(n: Int): Int
extern fn rejected(n: Int): Int throws Error::Rejected
extern fn later(n: Int): Int throws Error::Rejected
values = [ready(0), ready(1), ready(2), ready(3), ready(4), ready(5), ready(6), ready(7)]
errors = [rejected(0), rejected(1), rejected(2), rejected(3), rejected(4), rejected(5), rejected(6), rejected(7)]
pendingValue = later(20)
pendingError = later(21)";

fn rejected(program: &Program, number: i64) -> Value {
    program
        .make(
            "test:Error::Rejected",
            Value::object([("number", number.into())]),
        )
        .unwrap()
}

type AnswerLater = (i64, CallId, Fulfil);

fn load() -> (Program, mpsc::Receiver<AnswerLater>) {
    let mut bindings = Bindings::new();
    let (answers, pending) = mpsc::channel();
    bindings.function("test:ready", |n: i64| n * 2);
    bindings.function("test:rejected", |call: &OperationCall<'_>, n: i64| {
        Answer::Error(rejected(call.program(), n))
    });
    bindings.function("test:later", move |call: &OperationCall<'_>, n: i64| {
        let (pending, fulfil) = call.pending();
        answers.send((n, call.id(), fulfil)).unwrap();
        pending
    });
    let loaded = Program::load_text(
        Load {
            files: Arc::new(MemoryHost::new()),
            options: Options::new(),
            module_name: Some("test"),
            jobs: &Sequential,
            bindings,
        },
        "threads.gcsls",
        TEXT,
    );
    assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
    (loaded.program.unwrap(), pending)
}

fn result(request: &mut Request) -> Result<Handle, gcsl2::Failure> {
    let Stop::Finished(result) = request.run() else {
        panic!("the request should finish")
    };
    result
}

#[derive(Debug, PartialEq, Eq)]
struct ReportedFailure {
    diagnostic: Arc<Diagnostic>,
    trace: Vec<Span>,
    error: String,
}

fn observed(request: &mut Request) -> Result<String, ReportedFailure> {
    fn shown(value: &Handle) -> String {
        Value::from_gcsl(value).unwrap().to_string()
    }
    result(request)
        .map(|handle| shown(&handle))
        .map_err(|failure| ReportedFailure {
            diagnostic: failure.diagnostic,
            trace: failure.trace,
            error: shown(&failure.error.unwrap()),
        })
}

struct Targets {
    value: Handle,
    error: Handle,
    pending: Handle,
}

fn targets(program: &Program) -> Vec<Targets> {
    let root = result(&mut program.request(Want::Look(program.root()))).unwrap();
    let Some(View::Object(fields)) = root.view() else {
        panic!("the program's fields")
    };
    let field = |name| {
        fields
            .iter()
            .find(|(key, _)| key.is(name))
            .unwrap()
            .1
            .clone()
    };
    let list = |name| {
        let handle = result(&mut program.request(Want::Look(field(name)))).unwrap();
        let Some(View::List(items)) = handle.view() else {
            panic!("the list")
        };
        assert_eq!(items.len(), THREADS);
        items
    };
    list("values")
        .into_iter()
        .zip(list("errors"))
        .enumerate()
        .map(|(i, (value, error))| {
            let pending = field(if i % 2 == 0 {
                "pendingValue"
            } else {
                "pendingError"
            });
            Targets {
                value,
                error,
                pending,
            }
        })
        .collect()
}

fn start(program: &Program, target: Handle) -> (Request, Demand) {
    let mut request = program.request(Want::Complete(target));
    let Stop::Waiting(mut demands) = request.run() else {
        panic!("the host has not answered")
    };
    assert_eq!(demands.len(), 1);
    (request, demands.pop().unwrap())
}

#[derive(Debug, PartialEq, Eq)]
struct Observed {
    demand: (Span, Vec<Span>),
    pending: Result<String, ReportedFailure>,
    value: String,
    error: ReportedFailure,
}

fn finish(program: &Program, targets: Targets, request: &mut Request, demand: Demand) -> Observed {
    assert!(demand.is_settled());
    Observed {
        demand: (demand.place, demand.chain),
        pending: observed(request),
        value: observed(&mut program.request(Want::Complete(targets.value))).unwrap(),
        error: observed(&mut program.request(Want::Complete(targets.error))).unwrap_err(),
    }
}

fn host_answers(program: &Program, pending: &mpsc::Receiver<AnswerLater>, ids: &[CallId]) {
    thread::scope(|scope| {
        let mut calls = [None, None];
        for _ in 0..2 {
            let (number, id, fulfil) = pending.recv_timeout(LIMIT).unwrap();
            let index = usize::try_from(number - 20).unwrap();
            assert!(
                calls[index].replace(id).is_none(),
                "each call is issued once"
            );
            scope.spawn(move || {
                if number == 20 {
                    fulfil.value(40_i64);
                } else {
                    fulfil.error(rejected(program, number));
                }
            });
        }
        for (index, &id) in ids.iter().enumerate() {
            assert_eq!(Some(id), calls[index % 2]);
        }
        assert!(pending.try_recv().is_err(), "there were only two calls");
    });
}

fn serial() -> Vec<Observed> {
    let (program, pending) = load();
    let stopped: Vec<_> = targets(&program)
        .into_iter()
        .map(|targets| {
            let (request, demand) = start(&program, targets.pending.clone());
            (targets, request, demand)
        })
        .collect();
    let ids: Vec<_> = stopped.iter().map(|(_, _, demand)| demand.call).collect();
    host_answers(&program, &pending, &ids);
    stopped
        .into_iter()
        .map(|(targets, mut request, demand)| finish(&program, targets, &mut request, demand))
        .collect()
}

fn parallel() -> Vec<Observed> {
    let (program, pending) = load();
    let targets = targets(&program);
    let gate = Barrier::new(THREADS);
    thread::scope(|scope| {
        let (arrived, all) = mpsc::channel();
        let mut workers = Vec::new();
        for (index, targets) in targets.into_iter().enumerate() {
            let (answered, wait) = mpsc::channel();
            let arrived = arrived.clone();
            let program = &program;
            let gate = &gate;
            let worker = scope.spawn(move || {
                gate.wait();
                let (mut request, demand) = start(program, targets.pending.clone());
                arrived.send((index, demand.call)).unwrap();
                wait.recv().expect("the host settled the calls");
                finish(program, targets, &mut request, demand)
            });
            workers.push((answered, worker));
        }
        drop(arrived);
        let mut ids: Vec<_> = (0..THREADS)
            .map(|_| all.recv_timeout(LIMIT).unwrap())
            .collect();
        ids.sort_by_key(|&(index, _)| index);
        host_answers(
            &program,
            &pending,
            &ids.iter().map(|&(_, id)| id).collect::<Vec<_>>(),
        );
        let handles: Vec<_> = workers
            .into_iter()
            .map(|(answered, worker)| {
                answered.send(()).unwrap();
                worker
            })
            .collect();
        handles
            .into_iter()
            .map(|worker| worker.join().unwrap())
            .collect()
    })
}

#[test]
fn eight_request_threads_agree_with_one_across_fifty_fresh_programs() {
    let expected = serial();
    for (index, observed) in expected.iter().enumerate() {
        assert_eq!(observed.value, (index * 2).to_string());
        assert!(observed.error.error.contains(&format!("number = {index}")));
        if index % 2 == 0 {
            assert_eq!(observed.pending.as_deref(), Ok("40"));
        } else {
            assert!(
                observed
                    .pending
                    .as_ref()
                    .unwrap_err()
                    .error
                    .contains("number = 21")
            );
        }
    }
    for round in 0..50 {
        assert_eq!(parallel(), expected, "round {round}");
    }
}
