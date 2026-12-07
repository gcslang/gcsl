//! Ordered calls overtaken by an earlier call's failure, when the program
//! ran ahead of the earlier call while its result was pending: what each
//! stop tells the host, that the outcome is the one the program has when
//! every call is answered at once, and that a host that keeps the order
//! always reaches a finish.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use gcsl2::{
    Answer, Bindings, CallId, Fulfil, Load, MemoryHost, OperationCall, Options, Order, Program,
    Request, Sequential, Stop, Value, Want,
};

/// How the host answers `write(0)`. Every other call gives its argument.
#[derive(Clone, Copy, Debug)]
enum First {
    /// With an error it throws.
    Fails,
    /// With an error it does not throw, which aborts.
    Aborts,
}

/// A call of `write`, issued and answered later.
struct Issued {
    call: CallId,
    order: Order,
    n: i64,
    fulfil: Option<Fulfil>,
}

type Calls = Arc<Mutex<Vec<Issued>>>;

const DECLARE: &str = "extern fn write(n: Int) -> Int throws Error::Message\n";

/// `text`, after the declaration of the ordered `write`, whose calls are
/// answered at once if `later` is not given, and otherwise later, through
/// the calls kept there.
fn load(text: &str, first: First, later: Option<Calls>) -> Program {
    let mut bindings = Bindings::new();
    bindings.function(
        "test:write",
        move |call: &OperationCall<'_>, n: i64| -> Answer {
            let Some(calls) = &later else {
                return answer(call.program(), first, n);
            };
            let (pending, fulfil) = call.pending();
            calls.lock().unwrap().push(Issued {
                call: call.id(),
                order: call.order().expect("`write` is ordered"),
                n,
                fulfil: Some(fulfil),
            });
            Answer::Pending(pending)
        },
    );
    let loaded = Program::load_text(
        Load {
            files: Arc::new(MemoryHost::new()),
            options: Options::new(),
            module_name: Some("test"),
            jobs: &Sequential,
            bindings,
        },
        "input.gcsls",
        &format!("{DECLARE}{text}"),
    );
    assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
    loaded.program.expect("a program")
}

/// What the host answers `write(n)` with.
fn answer(program: &Program, first: First, n: i64) -> Answer {
    match (n, first) {
        (0, First::Fails) => Answer::Error(message_error(program)),
        (0, First::Aborts) => Answer::Error(Value::Int(3.into())),
        _ => Answer::Value(Value::Int(n.into())),
    }
}

fn message_error(program: &Program) -> Value {
    program
        .make("prelude:Error::Message", "from the host".into())
        .unwrap()
}

/// Gives `issued` its answer.
fn perform(program: &Program, first: First, issued: &mut Issued) {
    let fulfil = issued.fulfil.take().expect("performed once");
    match answer(program, first, issued.n) {
        Answer::Value(value) => fulfil.value(value),
        Answer::Error(error) => fulfil.error(error),
        _ => unreachable!("`answer` gives a value or an error"),
    }
}

/// A stop's outcome, as a test compares it.
fn shown(stop: Stop) -> String {
    match stop {
        Stop::Finished(Ok(handle)) => format!("value {:?}", handle.view()),
        Stop::Finished(Err(failure)) => format!(
            "failure {:?} {:?}, abort {}",
            failure.diagnostic,
            failure.trace,
            failure.is_abort()
        ),
        Stop::Waiting(_) => "waiting".to_owned(),
    }
}

/// The outcome of `text` with every call answered at once.
fn at_once(text: &str, first: First) -> String {
    let program = load(text, first, None);
    shown(program.request(Want::Look(program.root())).run())
}

/// What a host that keeps the order saw: the argument of each call
/// issued, of each call it was told was overtaken, and of each call it
/// performed, and the outcome.
#[derive(Debug)]
struct Kept {
    issued: Vec<i64>,
    overtaken: Vec<i64>,
    performed: Vec<i64>,
    outcome: String,
}

/// The argument of `call`.
fn argument(calls: &[Issued], call: CallId) -> i64 {
    calls.iter().find(|issued| issued.call == call).unwrap().n
}

/// The arguments of `calls`, in order.
fn arguments(calls: &[Issued], of: impl IntoIterator<Item = CallId>) -> Vec<i64> {
    let mut arguments: Vec<i64> = of.into_iter().map(|call| argument(calls, call)).collect();
    arguments.sort_unstable();
    arguments
}

/// Checks that the demands of a stop name every call issued that is not
/// answered and was not overtaken: the one the run waits for, and those of
/// the steps it ran ahead of, whose answers can fail it.
fn names_every_call(demands: &[gcsl2::Demand], calls: &[Issued], overtaken: &HashSet<CallId>) {
    let unanswered = calls
        .iter()
        .filter(|issued| issued.fulfil.is_some() && !overtaken.contains(&issued.call))
        .map(|issued| issued.call);
    assert_eq!(
        arguments(calls, demands.iter().map(|demand| demand.call)),
        arguments(calls, unanswered),
        "the calls a stop names"
    );
}

/// Whether requests cut their strands at every value, which can make a
/// run wait sooner than it would, rather than go on ahead.
fn cutting() -> bool {
    std::env::var_os("GCSL2_CUT_CHECK").is_some()
}

/// Runs `text` for a host that keeps the order: after each stop it
/// performs, on each main line, the call with the lowest number that it
/// has not performed and was not told was overtaken, and steps again. It
/// never performs a call it was told was overtaken. Panics if it is left
/// waiting with nothing to perform.
fn keep_order(text: &str, first: First) -> Kept {
    let calls = Calls::default();
    let program = load(text, first, Some(calls.clone()));
    let mut request = program.request(Want::Look(program.root()));
    keep_order_of(&program, first, &calls, &mut request)
}

fn keep_order_of(program: &Program, first: First, calls: &Calls, request: &mut Request) -> Kept {
    let mut overtaken = HashSet::new();
    let mut performed = Vec::new();
    for _ in 0..50 {
        let stop = request.run();
        overtaken.extend(request.overtaken());
        let mut calls = calls.lock().unwrap();
        if let Stop::Waiting(demands) = &stop {
            names_every_call(demands, &calls, &overtaken);
        } else {
            return Kept {
                issued: arguments(&calls, calls.iter().map(|issued| issued.call)),
                overtaken: arguments(&calls, overtaken),
                performed,
                outcome: shown(stop),
            };
        }
        let mut lowest: HashMap<_, usize> = HashMap::new();
        for (at, issued) in calls.iter().enumerate() {
            if issued.fulfil.is_none() || overtaken.contains(&issued.call) {
                continue;
            }
            let line = issued.order.line;
            if lowest
                .get(&line)
                .is_none_or(|known| calls[*known].order.number > issued.order.number)
            {
                lowest.insert(line, at);
            }
        }
        assert!(
            !lowest.is_empty(),
            "a host that keeps the order was left waiting with nothing to perform"
        );
        for at in lowest.into_values() {
            performed.push(calls[at].n);
            perform(program, first, &mut calls[at]);
        }
    }
    panic!("a host that keeps the order did not reach a finish in 50 steps")
}

/// Shapes in which the program's value is a call issued after `write(0)`,
/// which the program ran ahead of: the run stops on the later call.
const LATER_CALL_IS_THE_VALUE: [&str; 3] = [
    "write(0)\nwrite(1)",
    "write(0)\nwrite(1) + 1",
    "write(0)\nlet r = write(1)\nr + 1",
];

#[test]
fn a_failure_given_while_the_run_waits_for_a_later_call_fails_the_run_as_in_order() {
    for text in LATER_CALL_IS_THE_VALUE {
        for first in [First::Fails, First::Aborts] {
            let kept = keep_order(text, first);
            // The run goes on ahead of `write(0)` and issues `write(1)`,
            // unless it is cut, which can make it wait sooner. Each call
            // issued after `write(0)` is overtaken, and never performed.
            if !cutting() {
                assert_eq!(kept.issued, [0, 1], "{text} {first:?}");
            }
            assert_eq!(kept.overtaken, kept.issued[1..], "{text} {first:?}");
            assert_eq!(kept.performed, [0], "{text} {first:?}");
            assert_eq!(kept.outcome, at_once(text, first), "{text} {first:?}");
        }
    }
}

#[test]
fn every_stop_names_the_calls_of_the_steps_the_run_ran_ahead_of() {
    // Stepped again with nothing answered, the run stops at once, finding
    // what waits for `write(0)`'s step in the work it set aside.
    for text in LATER_CALL_IS_THE_VALUE {
        let calls = Calls::default();
        let program = load(text, First::Fails, Some(calls.clone()));
        let mut request = program.request(Want::Look(program.root()));
        for _ in 0..2 {
            let Stop::Waiting(demands) = request.run() else {
                panic!("nothing is answered")
            };
            names_every_call(&demands, &calls.lock().unwrap(), &HashSet::new());
        }
    }
}

#[test]
fn a_failure_a_try_catches_overtakes_only_the_calls_inside_the_try() {
    // The `try` waits for `write(0)` before it gives its value, so
    // `write(a)` is issued after the failure is caught, and is performed.
    let text = "let a = try { write(0); 1 } catch 2\nwrite(a)";
    let kept = keep_order(text, First::Fails);
    assert!(kept.overtaken.is_empty(), "{kept:?}");
    assert_eq!(kept.performed, [0, 2]);
    assert_eq!(kept.outcome, at_once(text, First::Fails));
    // Here the `try` waits for `write(1)`, its body's value, which
    // `write(0)`'s failure overtook: the `try` catches that failure.
    let text = "try { write(0); write(1) } catch 7";
    let kept = keep_order(text, First::Fails);
    if !cutting() {
        assert_eq!(kept.issued, [0, 1]);
    }
    assert_eq!(kept.overtaken, kept.issued[1..]);
    assert_eq!(kept.performed, [0]);
    assert_eq!(kept.outcome, at_once(text, First::Fails));
    assert_eq!(kept.outcome, "value Some(Int(7))");
}
