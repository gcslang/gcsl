//! Replay host tests with the same sequence of requests on eight workers.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;

use gcsl2::{
    CallId, Diagnostic, FromGcsl, Handle, Program, Request, Span, Stop, Value, View, Want,
};

pub type Job = Box<dyn FnOnce() + Send>;

thread_local! {
    static REPLAY: RefCell<Option<Arc<Replay>>> = const { RefCell::new(None) };
    static IN_REQUEST: Cell<bool> = const { Cell::new(false) };
}

struct ActiveReplay(Option<Arc<Replay>>);

impl ActiveReplay {
    fn enter(replay: Arc<Replay>) -> Self {
        Self(REPLAY.replace(Some(replay)))
    }
}

impl Drop for ActiveReplay {
    fn drop(&mut self) {
        REPLAY.set(self.0.take());
    }
}

struct Replay {
    workers: Vec<mpsc::Sender<Job>>,
    next: AtomicUsize,
    trace: Mutex<Trace>,
}

#[derive(Default)]
struct Trace {
    calls: HashMap<CallId, usize>,
    stops: Vec<Observation>,
}

#[derive(Debug, PartialEq, Eq)]
enum Observation {
    Value(String),
    Failure(Box<Diagnostic>, Vec<Span>, Option<String>),
    Demands(Vec<(usize, Span, Vec<Span>)>),
}

fn shown(handle: &Handle) -> String {
    match handle.view() {
        Some(View::Callable(callable)) => format!("{:?}", callable.definition()),
        _ => Value::from_gcsl(handle).map_or_else(|_| "<lazy>".into(), |value| value.to_string()),
    }
}

impl Trace {
    fn record(&mut self, stop: &Stop) {
        let observation = match stop {
            Stop::Finished(Ok(handle)) => Observation::Value(shown(handle)),
            Stop::Finished(Err(failure)) => Observation::Failure(
                Box::new((*failure.diagnostic).clone()),
                failure.trace.clone(),
                failure.error.as_ref().map(shown),
            ),
            Stop::Waiting(demands) => Observation::Demands(
                demands
                    .iter()
                    .map(|demand| {
                        let next = self.calls.len();
                        let call = *self.calls.entry(demand.call).or_insert(next);
                        (call, demand.place, demand.chain.clone())
                    })
                    .collect(),
            ),
        };
        self.stops.push(observation);
    }
}

pub struct TestRequest {
    request: Option<Request>,
    replay: Option<Arc<Replay>>,
}

pub trait RequestForTest {
    fn test_request(&self, want: Want) -> TestRequest;
}

impl RequestForTest for Program {
    fn test_request(&self, want: Want) -> TestRequest {
        TestRequest {
            request: Some(self.request(want)),
            replay: REPLAY.with(|replay| replay.borrow().clone()),
        }
    }
}

impl TestRequest {
    pub fn run(&mut self) -> Stop {
        let Some(replay) = &self.replay else {
            return self.request.as_mut().unwrap().run();
        };
        let request = self.request.take().unwrap();
        let (request, stop) = if replay.workers.is_empty() || IN_REQUEST.get() {
            observe(request, replay.clone())
        } else {
            let (send, receive) = mpsc::channel();
            let next = replay.next.fetch_add(1, Ordering::Relaxed) % replay.workers.len();
            let context = replay.clone();
            replay.workers[next]
                .send(Box::new(move || {
                    send.send(observe(request, context)).unwrap();
                }))
                .unwrap();
            receive.recv().expect("the request's worker returned it")
        };
        self.request = Some(request);
        stop
    }
}

impl Deref for TestRequest {
    type Target = Request;

    fn deref(&self) -> &Request {
        self.request.as_ref().unwrap()
    }
}

impl DerefMut for TestRequest {
    fn deref_mut(&mut self) -> &mut Request {
        self.request.as_mut().unwrap()
    }
}

fn observe(mut request: Request, replay: Arc<Replay>) -> (Request, Stop) {
    let _active = ActiveReplay::enter(replay.clone());
    // A request made inside a callback must remain on its calling thread.
    let nested = IN_REQUEST.replace(true);
    let stop = request.run();
    IN_REQUEST.set(nested);
    replay.trace.lock().unwrap().record(&stop);
    (request, stop)
}

fn record(test: fn(), workers: Vec<mpsc::Sender<Job>>, start: usize) -> Vec<Observation> {
    let replay = Arc::new(Replay {
        workers,
        next: AtomicUsize::new(start),
        trace: Mutex::new(Trace::default()),
    });
    let _active = ActiveReplay::enter(replay.clone());
    test();
    std::mem::take(&mut replay.trace.lock().unwrap().stops)
}

pub fn compare(tests: &[(&str, fn())]) {
    thread::scope(|scope| {
        let mut workers = Vec::new();
        for _ in 0..8 {
            let (send, receive) = mpsc::channel::<Job>();
            scope.spawn(move || {
                for job in receive {
                    job();
                }
            });
            workers.push(send);
        }
        for (start, &(name, test)) in tests.iter().enumerate() {
            let serial = record(test, Vec::new(), start);
            let distributed = record(test, workers.clone(), start);
            assert_eq!(serial, distributed, "{name}");
        }
    });
}
