//! A program's shared graph of values.
//!
//! A host loads a program once and makes many requests into it, on threads
//! of its choosing: see `docs/design/effects-and-requests.md`, section 3. The
//! values those requests compute are one graph, which they share, so that
//! each value is computed at most once however many requests need it.
//!
//! The graph holds the program, and each global's lazy value, made the
//! first time code reads one of its fragment's globals, when the fragment's
//! root body is run. Running a root body only makes pending values,
//! computing nothing, so it is run under the fragment's lock. A global
//! lives as long as the graph: the program keeps every value it has
//! computed until it is dropped (Jack's decision 7 on the plan).
//!
//! The graph also keeps what the entry fragment's root node reads, so that
//! every request for the program's value reads the same slots. The root
//! node itself is evaluated again for each request, from those slots, as a
//! value made by code that runs is; the slots are computed once.
//!
//! # Waiting for another thread
//!
//! A value being computed records which run of the evaluator computes it:
//! a machine running a strand, on one thread, from when it starts until it
//! stops. A run that needs a value another is computing:
//!
//! - fails with "depends on itself" if the other run is on its own thread,
//!   which is running it now and so cannot finish it first: as when a
//!   value needs itself, or a request made inside a host's callback needs
//!   a value the calling request is computing;
//! - otherwise waits for it, blocking, as the engine's runners wait for
//!   each other. Work on another thread is bounded by the program, not by
//!   a host, while that thread runs it. Before blocking it follows what
//!   each run waits for, from the run computing the value: if that comes
//!   back to itself, the values need each other, and it fails with
//!   "depends on itself" rather than deadlocking.
//!
//! The graph keeps, for each run under way, its thread and the value it
//! waits for, behind one lock, which a run takes only to start, to stop,
//! and to wait. A run that waits marks the value it waits for, under that
//! lock, and whatever finishes computing a marked value wakes every run
//! that waits, after letting go of the value's own lock; so the order of
//! locks is always the graph's and then a value's, and computing a value
//! that nothing waits for costs nothing more.
//!
//! A run that waits for a host is the plan's step 5, and does not block.

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::thread::ThreadId;

use crate::error::EvalError;
use crate::eval::{self, Machine};
use crate::ir::{BodyId, FragmentId, GlobalId, OpId, Program};
use crate::lazy::{Code, Env, Lazy, RunId};
use crate::operation::{CallKey, Issue, LazyValue, Need};
use crate::value::Value;

/// A program's shared graph of values, which every evaluation of it reads,
/// on whatever threads, so that each value is computed at most once for
/// the program. A thread that needs a value another is computing waits for
/// it, unless the two need each other, which fails as a value that
/// depends on itself.
pub struct Graph {
    program: Arc<Program>,
    /// What answers the program's operations, if anything does.
    issue: Option<Arc<dyn Issue>>,
    /// For each operation, how far each of its arguments is computed
    /// before a call of it is issued.
    needs: Box<[Box<[Need]>]>,
    /// Each unordered call issued.
    calls: Mutex<HashMap<CallKey, Issued>>,
    /// For each fragment, once its root body has run, the lazy values of
    /// the slots its entry node reads, if it has one.
    roots: Box<[OnceLock<Box<[Lazy]>>]>,
    /// The lazy value of each global, once its fragment's root body has
    /// run.
    globals: Box<[OnceLock<Lazy>]>,
    /// The runs under way.
    runs: Mutex<HashMap<RunId, Running>>,
    /// Signalled when a value a run waits for is computed, or fails.
    finished: Condvar,
    /// How many times a run blocked, and how many times one found a cycle
    /// through a run on another thread, so that tests know they reach
    /// both.
    #[cfg(test)]
    counts: [std::sync::atomic::AtomicUsize; 2],
    /// What a test does each time a run begins computing a slot's value,
    /// once the value records the run: so that a test can hold runs where
    /// it wants them.
    #[cfg(test)]
    began: OnceLock<Box<dyn Fn() + Send + Sync>>,
}

/// An unordered call issued.
struct Issued {
    /// Its answer.
    answer: Lazy,
    /// The arguments it was issued with, kept so that the addresses its
    /// key holds stay theirs.
    _args: Box<[LazyValue]>,
}

/// A run of the evaluator under way, as the graph knows it.
struct Running {
    /// The thread running it.
    thread: ThreadId,
    /// The value it waits for, if it waits.
    waits_for: Option<Lazy>,
}

/// What a run that needed a value another is computing found.
pub(crate) enum Waited {
    /// The value is no longer being computed by the run it was: it is
    /// computed, or failed, or being computed by another.
    Changed,
    /// Waiting would never end: the value needs, through what each run
    /// waits for, a value the run that needed it is computing.
    DependsOnItself,
}

impl Graph {
    /// A graph of `program`'s values, none of them made yet. Nothing
    /// answers its operations: a call of one aborts.
    pub fn new(program: impl Into<Arc<Program>>) -> Self {
        let program = program.into();
        let needs = program
            .operations()
            .iter()
            .map(|operation| vec![Need::Lazy; operation.params.len()].into())
            .collect();
        Self::made(program, None, needs)
    }

    /// A graph of `program`'s values, none of them made yet, whose
    /// operations `issue` answers.
    ///
    /// # Panics
    ///
    /// If `issue` does not give a need for each parameter of an operation.
    pub fn with_operations(program: impl Into<Arc<Program>>, issue: Arc<dyn Issue>) -> Self {
        let program = program.into();
        let needs = program
            .operations()
            .iter()
            .enumerate()
            .map(|(index, operation)| {
                let needs = issue.needs(OpId::new(index));
                assert_eq!(
                    needs.len(),
                    operation.params.len(),
                    "a need for each parameter of `{}`",
                    operation.name
                );
                needs.into()
            })
            .collect();
        Self::made(program, Some(issue), needs)
    }

    fn made(
        program: Arc<Program>,
        issue: Option<Arc<dyn Issue>>,
        needs: Box<[Box<[Need]>]>,
    ) -> Self {
        Self {
            issue,
            needs,
            calls: Mutex::new(HashMap::new()),
            roots: (0..program.fragment_count())
                .map(|_| OnceLock::new())
                .collect(),
            globals: (0..program.global_count())
                .map(|_| OnceLock::new())
                .collect(),
            program,
            runs: Mutex::new(HashMap::new()),
            finished: Condvar::new(),
            #[cfg(test)]
            counts: Default::default(),
            #[cfg(test)]
            began: OnceLock::new(),
        }
    }

    /// Calls what a test asked to be called when a run begins computing a
    /// slot's value, if it asked.
    #[cfg(test)]
    pub(crate) fn began(&self) {
        if let Some(began) = self.began.get() {
            began();
        }
    }

    /// The program.
    pub fn program(&self) -> &Arc<Program> {
        &self.program
    }

    /// What answers the program's operations, if anything does.
    pub(crate) fn issuer(&self) -> Option<&dyn Issue> {
        self.issue.as_deref()
    }

    /// How far each argument of a call of `op` is computed before it is
    /// issued.
    pub(crate) fn needs(&self, op: OpId) -> &[Need] {
        &self.needs[op.index()]
    }

    /// The answer of the unordered call `key`, made by `make` from the
    /// call's arguments if no identical call has been made.
    pub(crate) fn unordered(
        &self,
        key: CallKey,
        args: Box<[LazyValue]>,
        make: impl FnOnce(Box<[LazyValue]>) -> Lazy,
    ) -> Lazy {
        // Held only to look up and insert, which cannot panic, so never
        // poisoned.
        let mut calls = self
            .calls
            .lock()
            .expect("the table of calls is never poisoned");
        calls
            .entry(key)
            .or_insert_with(|| Issued {
                answer: make(args.clone()),
                _args: args,
            })
            .answer
            .clone()
    }

    /// The program's value, computed in full: every field of an object it
    /// gives, however deeply nested, is computed before it returns. The
    /// values it reads are the graph's, so a second call computes again
    /// only the root node, from slots already computed.
    ///
    /// # Errors
    ///
    /// The first error raised while evaluating.
    pub fn evaluate(&self) -> Result<Value, EvalError> {
        #[cfg(feature = "cut-check")]
        return eval::cut::compare(
            |cutting| {
                // The plain run is made on a graph of its own, so that the
                // run that cuts computes everything again, on this one.
                if cutting {
                    Machine::new(self, true).run()
                } else {
                    Machine::new(&Graph::new(self.program.clone()), false).run()
                }
            },
            eval::same_outcome,
            |outcome| format!("{outcome:?}"),
        );
        #[cfg(not(feature = "cut-check"))]
        Machine::new(self, false).run()
    }

    /// The message of `error`, an error that was thrown and not caught, as
    /// its `message()` method gives it, reading the graph's values: `None`
    /// if the program has no way to give it, or giving it fails.
    pub fn message(&self, error: &EvalError) -> Option<String> {
        eval::message(self, error)
    }

    /// What the entry node of `fragment`'s root body reads, after running
    /// the root body if it has not been run.
    pub(crate) fn root(&self, fragment: FragmentId) -> Env {
        Env {
            fragment,
            body: BodyId::ROOT,
            code: Code::Entry,
            values: self.run_root(fragment).into(),
        }
    }

    /// Runs `fragment`'s root body, unless it has been run, which makes
    /// its globals. Returns the lazy values of the slots its entry node
    /// reads.
    fn run_root(&self, fragment: FragmentId) -> &[Lazy] {
        self.roots[fragment.index()].get_or_init(|| {
            let program = &*self.program;
            let (slots, env) = eval::run(program, fragment, BodyId::ROOT, Vec::new(), &[], &None);
            for (global, slot) in program.fragment_globals(fragment) {
                let made = self.globals[global.index()].set(slots[slot.index()].clone());
                debug_assert!(made.is_ok(), "a global is made once, by its fragment");
            }
            env.values
        })
    }

    /// The lazy value of `global`, after running its fragment's root body
    /// if this is the first of its globals read.
    pub(crate) fn global(&self, global: GlobalId) -> Lazy {
        if let Some(lazy) = self.globals[global.index()].get() {
            return lazy.clone();
        }
        self.run_root(self.program.global(global).fragment);
        self.globals[global.index()]
            .get()
            .expect("running a fragment's root body makes its globals")
            .clone()
    }

    /// The runs under way, locked.
    fn runs(&self) -> MutexGuard<'_, HashMap<RunId, Running>> {
        // Held only to read and change the table, and to wait, which
        // cannot panic, so never poisoned.
        self.runs
            .lock()
            .expect("the table of runs is never poisoned")
    }

    /// Records that a run starts, on this thread, and returns it.
    pub(crate) fn start_run(&self) -> RunId {
        let run = RunId::new();
        self.runs().insert(
            run,
            Running {
                thread: std::thread::current().id(),
                waits_for: None,
            },
        );
        run
    }

    /// Records that `run` has stopped. A run that stops has finished or
    /// failed every value it was computing, unless it panicked.
    pub(crate) fn stop_run(&self, run: RunId) {
        // Not while panicking with the lock held, which never happens.
        if let Ok(mut runs) = self.runs.lock() {
            runs.remove(&run);
        }
    }

    /// Wakes every run that waits for a value, after one that a run waits
    /// for was computed or failed.
    pub(crate) fn wake(&self) {
        let _runs = self.runs();
        self.finished.notify_all();
    }

    /// Waits until `lazy`, which `me` needs, is no longer being computed by
    /// another run, unless that would never end. `me` must be running on
    /// this thread.
    ///
    /// # Panics
    ///
    /// If the run computing it stopped without finishing it, which only a
    /// panic in that run does.
    pub(crate) fn wait_for(&self, me: RunId, lazy: &Lazy) -> Waited {
        let mut runs = self.runs();
        let thread = runs[&me].thread;
        loop {
            let Some(by) = lazy.running_by().filter(|by| *by != me) else {
                return Waited::Changed;
            };
            let Some(running) = runs.get(&by) else {
                panic!("a value is being computed by a run that stopped without finishing it");
            };
            if running.thread == thread {
                return Waited::DependsOnItself;
            }
            // Follow what each run waits for, from the one computing the
            // value. Each run waits for at most one value, so the chain
            // has no branches, and it is at most as long as there are
            // runs.
            let mut next = by;
            for _ in 0..runs.len() {
                let Some(waits_for) = runs.get(&next).and_then(|run| run.waits_for.as_ref()) else {
                    break;
                };
                match waits_for.running_by() {
                    Some(run) if run == me => {
                        #[cfg(test)]
                        self.counts[1].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        return Waited::DependsOnItself;
                    }
                    Some(run) => next = run,
                    None => break,
                }
            }
            // Marked under the table's lock, so that whatever finishes it
            // wakes this run only once it waits.
            if !lazy.wait_on(by) {
                continue;
            }
            runs.get_mut(&me)
                .expect("a run waits while it runs")
                .waits_for = Some(lazy.clone());
            #[cfg(test)]
            self.counts[0].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            runs = self
                .finished
                .wait(runs)
                .expect("the table of runs is never poisoned");
            runs.get_mut(&me)
                .expect("a run waits while it runs")
                .waits_for = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use gcsl2_diagnostics::{SourceMap, Span, TextRange, TextSize};

    use super::*;
    use crate::int::Int;
    use crate::ir::{ArithOp, NodeId, NodeKind, NumKind, ProgramBuilder};
    use crate::lazy::count;

    pub(super) fn span() -> Span {
        Span::new(
            SourceMap::new().add("test", ""),
            TextRange::at(TextSize::new(0), TextSize::new(1)),
        )
    }

    pub(super) fn int(builder: &mut ProgramBuilder, value: i64) -> NodeId {
        builder.add(NodeKind::Const(Value::Int(Int::from(value))), span())
    }

    /// A program of `count` fragments, each with one global that adds one
    /// to the global of the fragment before, read twice, and whose value
    /// is the last global.
    pub(super) fn chain(count: usize) -> Program {
        let mut builder = ProgramBuilder::new();
        let one = int(&mut builder, 1);
        let mut global = {
            let slot = builder.slot(one);
            builder.global(BodyId::ROOT, slot)
        };
        for _ in 1..count {
            let root = builder.begin_fragment();
            let saved = builder.open_only(vec![root]);
            let a = builder.add(NodeKind::Global(global), span());
            let b = builder.add(NodeKind::Global(global), span());
            let sum = builder.add(NodeKind::Arith(ArithOp::Add, NumKind::Int, a, b), span());
            let one = int(&mut builder, 1);
            let next = builder.add(
                NodeKind::Arith(ArithOp::Sub, NumKind::Int, sum, one),
                span(),
            );
            let slot = builder.slot(next);
            global = builder.global(root, slot);
            builder.reopen_only(saved);
        }
        let entry = builder.begin_fragment();
        builder.open_only(vec![entry]);
        let root = builder.add(NodeKind::Global(global), span());
        builder.finish(root)
    }

    #[test]
    fn a_graph_makes_its_globals_once_however_often_it_is_evaluated() {
        let graph = Graph::new(chain(100));
        assert_eq!(graph.evaluate().unwrap().to_string(), "1");
        let kept = count::live();
        for _ in 0..3 {
            assert_eq!(graph.evaluate().unwrap().to_string(), "1");
            assert_eq!(count::live(), kept, "an evaluation keeps nothing more");
        }
        drop(graph);
        assert!(count::live() < kept, "a dropped graph lets its values go");
    }

    /// `node` plus one, `steps` times, one node at a time: work that takes
    /// long enough for other threads to need its value meanwhile.
    fn slowly(builder: &mut ProgramBuilder, mut node: NodeId, steps: usize) -> NodeId {
        for _ in 0..steps {
            let one = int(builder, 1);
            node = builder.add(
                NodeKind::Arith(ArithOp::Add, NumKind::Int, node, one),
                span(),
            );
        }
        node
    }

    /// A program of `count` fragments, each with one global, which is the
    /// global of the fragment before plus `steps`, and their globals.
    fn slow_chain(count: usize, steps: usize) -> (Program, Vec<GlobalId>) {
        let mut builder = ProgramBuilder::new();
        let zero = int(&mut builder, 0);
        let first = slowly(&mut builder, zero, steps);
        let slot = builder.slot(first);
        let mut globals = vec![builder.global(BodyId::ROOT, slot)];
        for _ in 1..count {
            let root = builder.begin_fragment();
            let saved = builder.open_only(vec![root]);
            let before = builder.add(NodeKind::Global(*globals.last().unwrap()), span());
            let next = slowly(&mut builder, before, steps);
            let slot = builder.slot(next);
            globals.push(builder.global(root, slot));
            builder.reopen_only(saved);
        }
        let entry = builder.begin_fragment();
        builder.open_only(vec![entry]);
        let root = builder.add(NodeKind::Global(*globals.last().unwrap()), span());
        (builder.finish(root), globals)
    }

    /// Each global of `graph` computed in full, in the order of `globals`,
    /// as their debug forms.
    fn compute(graph: &Graph, globals: &[GlobalId]) -> Vec<String> {
        globals
            .iter()
            .map(|global| match Machine::global(graph, *global).run() {
                Ok(value) => value.to_string(),
                Err(error) => format!("{:?}", error.kind),
            })
            .collect()
    }

    const THREADS: usize = 8;

    #[test]
    fn threads_that_share_a_graph_get_the_values_one_thread_gets() {
        let (program, globals) = slow_chain(24, 2_000);
        let program = Arc::new(program);
        let alone = compute(&Graph::new(program.clone()), &globals);
        assert_eq!(alone.last().unwrap(), "48000");
        let mut waits = 0;
        for _ in 0..50 {
            let graph = Graph::new(program.clone());
            std::thread::scope(|scope| {
                let threads: Vec<_> = (0..THREADS)
                    .map(|thread| {
                        let (graph, globals, alone) = (&graph, &globals, &alone);
                        scope.spawn(move || {
                            // Each thread asks for them in its own order,
                            // so that threads need values others compute.
                            let mut order: Vec<usize> = (0..globals.len()).collect();
                            order.rotate_left(thread * globals.len() / THREADS);
                            if thread % 2 == 1 {
                                order.reverse();
                            }
                            let asked: Vec<GlobalId> =
                                order.iter().map(|at| globals[*at]).collect();
                            let got = compute(graph, &asked);
                            for (at, value) in order.iter().zip(got) {
                                assert_eq!(value, alone[*at], "global {at} on thread {thread}");
                            }
                        })
                    })
                    .collect();
                for thread in threads {
                    thread.join().unwrap();
                }
            });
            waits += graph.counts[0].load(std::sync::atomic::Ordering::Relaxed);
        }
        assert!(waits > 0, "threads waited for each other");
    }

    /// A program of two fragments, built apart, each with one global that
    /// needs the other's, and the two globals.
    fn needing_each_other() -> (Program, [GlobalId; 2]) {
        let apart = || {
            let mut builder = ProgramBuilder::new();
            let other = builder.external_global();
            let zero = int(&mut builder, 0);
            let read = builder.add(NodeKind::Global(other), span());
            let value = builder.add(
                NodeKind::Arith(ArithOp::Add, NumKind::Int, zero, read),
                span(),
            );
            let slot = builder.slot(value);
            (builder.finish_apart(value).expect("one fragment"), slot)
        };
        let mut builder = ProgramBuilder::new();
        let globals = [builder.external_global(), builder.external_global()];
        let root = builder.add(NodeKind::Global(globals[0]), span());
        let linked = [(apart(), globals[1]), (apart(), globals[0])]
            .into_iter()
            .map(|((part, slot), other)| crate::ir::Linked {
                fragment: part.fragment().clone(),
                slot,
                links: Box::new([other]),
            })
            .collect();
        (builder.finish_linked(root, linked), globals)
    }

    #[test]
    fn values_that_need_each_other_from_two_threads_depend_on_themselves() {
        // Each thread begins computing its own value, and neither goes on
        // until both have, so that each needs a value the other is
        // computing. The first to look waits for the other; the second
        // finds that the first waits for the value it is computing itself,
        // and fails with "depends on itself"; the first then fails with
        // the failure of the value it waited for.
        let (program, globals) = needing_each_other();
        let program = Arc::new(program);
        for _ in 0..50 {
            let graph = Graph::new(program.clone());
            let both = Arc::new(std::sync::Barrier::new(2));
            let begun = std::sync::atomic::AtomicUsize::new(0);
            let made = graph.began.set(Box::new(move || {
                // Only the values the two threads begin with: each of the
                // two values is the first and only slot a thread computes.
                if begun.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 2 {
                    both.wait();
                }
            }));
            assert!(made.is_ok());
            let got: Vec<Vec<String>> = std::thread::scope(|scope| {
                let threads: Vec<_> = globals
                    .iter()
                    .map(|global| {
                        let graph = &graph;
                        scope.spawn(move || compute(graph, &[*global]))
                    })
                    .collect();
                threads
                    .into_iter()
                    .map(|thread| thread.join().unwrap())
                    .collect()
            });
            assert_eq!(got, [["DependsOnItself"], ["DependsOnItself"]]);
            let [blocked, across] = graph
                .counts
                .each_ref()
                .map(|count| count.load(std::sync::atomic::Ordering::Relaxed));
            // A thread that waits can be woken before the value it waits
            // for is finished, and waits again, so it can block more than
            // once.
            assert!(blocked >= 1, "one thread waited");
            assert_eq!(across, 1, "the other found the cycle through it");
        }
    }

    #[test]
    fn a_graph_shared_by_threads_lets_every_value_go_when_it_is_dropped() {
        let (program, globals) = slow_chain(12, 200);
        let before = count::live();
        let graph = Graph::new(program);
        // Each thread's count of values it made, less those it freed, which
        // can be fewer than none: see `count`.
        let counts: Vec<usize> = std::thread::scope(|scope| {
            let threads: Vec<_> = (0..THREADS)
                .map(|thread| {
                    let (graph, globals) = (&graph, &globals);
                    scope.spawn(move || {
                        let mut order = globals.clone();
                        order.rotate_left(thread);
                        compute(graph, &order);
                        count::live()
                    })
                })
                .collect();
            threads
                .into_iter()
                .map(|thread| thread.join().unwrap())
                .collect()
        });
        drop(graph);
        let alive = counts
            .into_iter()
            .fold(count::live().wrapping_sub(before), usize::wrapping_add);
        assert_eq!(alive, 0);
    }
}
