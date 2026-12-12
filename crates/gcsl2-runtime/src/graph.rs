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
//!   request made inside a host's callback needs a value the calling
//!   request is computing;
//! - otherwise waits for it, blocking, as the engine's runners wait for
//!   each other. Work on another thread is bounded by the program, not by
//!   a host, while that thread runs it. Before blocking it follows what
//!   each run waits for, from the run computing the value: if that comes
//!   back to a value it computes itself, the values need each other, in a
//!   cycle. Rather than deadlock, it sets its part of the cycle aside, for
//!   the run that waits for it to take up and find the whole cycle on its
//!   own stack, and waits until that run has: every value of a cycle fails
//!   as itself, however many threads it spans (see `Machine::cycle`).
//!
//! The graph keeps, for each run under way, its thread and the value it
//! waits for, behind one lock, which a run takes only to start, to stop,
//! and to wait. A run that waits marks the value it waits for, under that
//! lock, and whatever finishes computing a marked value wakes every run
//! that waits, after letting go of the value's own lock; so the order of
//! locks is always the graph's and then a value's, and computing a value
//! that nothing waits for costs nothing more.
//!
//! A run that waits for a host does not block. A value whose work waits for
//! a host's result holds its work, suspended, and a run that needs it stops
//! and reports the call: see [`crate::run`]. A run that is in a host's
//! callback, answering a call, is waiting for the host too: a run that
//! needs a value it computes, directly or through what each run waits for,
//! stops and reports that call, rather than block behind a host that might
//! take minutes. A run entering a callback wakes the runs that wait, so
//! that one already blocked finds that out.

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, Weak};
use std::thread::ThreadId;

use gcsl2_diagnostics::Span;

use crate::Identity;
use crate::error::EvalError;
use crate::eval::{self, Machine};
use crate::ir::{BodyId, FragmentId, GlobalId, OpId, Program};
use crate::lazy::{Captured, Code, Env, Lazy, RunId};
use crate::operation::{CallId, CallKey, Issue, LazyValue, Line, Need, Settle};
use crate::value::Value;
use crate::value_identity::ValueIdentities;

/// A program's shared graph of values, which every evaluation of it reads,
/// on whatever threads, so that each value is computed at most once for
/// the program. A thread that needs a value another is computing waits for
/// it, unless the two need each other, which fails as a value that
/// depends on itself.
pub struct Graph {
    program: Arc<Program>,
    pub(crate) identities: ValueIdentities,
    purities: OnceLock<Box<Mutex<crate::purity::Purities>>>,
    pub(crate) properties: OnceLock<Box<crate::run::PropertyCache>>,
    entry: OnceLock<Lazy>,
    /// The entry's main line: its file's top-level ordered calls, with
    /// those of the files whose main lines come before its value, are
    /// numbered on it, whichever run computes them.
    entry_line: Arc<Line>,
    /// Values held by pending results and their records. The leases
    /// refer back weakly in case a value needs its own pending result.
    retained: Arc<Mutex<HashMap<CallId, Lazy>>>,
    /// What answers the program's operations, if anything does.
    issue: Option<Arc<dyn Issue>>,
    /// Only a pending ordered host call can set a step aside. Check
    /// this once for all the try frames of the program.
    pub(crate) can_run_ahead: bool,
    /// For each operation, how far each of its arguments is computed
    /// before a call of it is issued.
    needs: Box<[Box<[Need]>]>,
    /// Each unordered call issued.
    unordered: Mutex<HashMap<CallKey, Lazy>>,
    /// For each fragment, once its root body has run, the lazy values of
    /// the slots its entry node reads, if it has one.
    roots: Box<[OnceLock<Captured>]>,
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

/// Retains a lazy host answer until it is taken up or dropped. The table
/// owns the value so a pending answer can refer back to its own work
/// without creating a strong cycle that outlives the graph.
#[derive(Debug)]
pub(crate) struct RetainedAnswer {
    key: CallId,
    target: crate::lazy::WeakLazy,
    table: Weak<Mutex<HashMap<CallId, Lazy>>>,
}

impl RetainedAnswer {
    fn remove(&self) -> Option<Lazy> {
        self.table
            .upgrade()?
            .lock()
            .expect("returned values did not panic")
            .remove(&self.key)
    }

    pub(crate) fn take(&self) -> Option<Lazy> {
        self.remove().or_else(|| self.upgrade())
    }

    pub(crate) fn upgrade(&self) -> Option<Lazy> {
        self.target.upgrade()
    }
}

impl Drop for RetainedAnswer {
    fn drop(&mut self) {
        drop(self.remove());
    }
}

/// A graph-owned value kept alive by a host's pending record.
pub struct RetainedValue(Arc<RetainedAnswer>);

impl RetainedValue {
    /// Gives the value while its graph is still alive.
    pub fn handle(&self) -> Option<LazyValue> {
        self.0.upgrade().map(LazyValue)
    }
}

/// A run of the evaluator under way, as the graph knows it.
struct Running {
    /// The thread running it.
    thread: ThreadId,
    /// The value it waits for, if it waits.
    waits_for: Option<Lazy>,
    /// The call a host's callback is answering on it, if one is.
    calling: Option<Calling>,
}

/// A call a host's callback is answering, on the thread of the run that
/// issued it.
#[derive(Clone)]
pub(crate) struct Calling {
    pub(crate) call: CallId,
    /// Where it is written.
    pub(crate) place: Span,
    /// Settled when the callback returns.
    pub(crate) settle: Arc<Settle>,
}

/// What a run that needed a value another is computing found.
pub(crate) enum Waited {
    /// The value is no longer being computed by the run it was: it is
    /// computed, or failed, or being computed by another.
    Changed,
    /// The value is computed by a run on the thread of the run that needed
    /// it, which is running it now, below a host's callback, and so cannot
    /// finish it first.
    DependsOnItself,
    /// Waiting would never end: the value needs, through what each run
    /// waits for, this value, which the run that needed it is computing.
    Cycle(Lazy),
    /// The value waits, through what each run waits for, for a call a
    /// host's callback is answering: the run that needed it is to stop and
    /// report the call, not block behind the host.
    Call(Calling),
}

impl Graph {
    /// Retains a value until this lease is dropped or the graph goes away.
    /// A pending record can keep the lease without owning the graph.
    pub fn retain(&self, value: LazyValue) -> RetainedValue {
        RetainedValue(self.retain_value(value.0))
    }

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
            can_run_ahead: issue.is_some() && program.operations().iter().any(|op| op.ordered),
            issue,
            entry: OnceLock::new(),
            entry_line: Line::new(),
            purities: OnceLock::new(),
            properties: OnceLock::new(),
            retained: Arc::default(),
            needs,
            unordered: Mutex::new(HashMap::new()),
            roots: (0..program.fragment_count())
                .map(|_| OnceLock::new())
                .collect(),
            globals: (0..program.global_count())
                .map(|_| OnceLock::new())
                .collect(),
            identities: ValueIdentities::new(program.clone()),
            program,
            runs: Mutex::new(HashMap::new()),
            finished: Condvar::new(),
            #[cfg(test)]
            counts: Default::default(),
            #[cfg(test)]
            began: OnceLock::new(),
        }
    }

    /// Whether invoking a known callable needs no host, according to
    /// the checked program's purity facts.
    pub fn callable_is_pure(&self, function: &crate::Function) -> bool {
        self.purities
            .get_or_init(Box::default)
            .lock()
            .expect("purity checking did not panic")
            .is_pure(&self.program, function.body(), function.this().is_some())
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

    /// The loaded file's result, which requests into this graph share.
    pub fn entry(&self) -> crate::LazyValue {
        crate::LazyValue(self.entry.get_or_init(Lazy::entry).clone())
    }

    /// Format the same entry the command has already completed, in this
    /// graph so the user's methods still have access to their globals.
    pub fn debug_result(&self, place: Span) -> Option<LazyValue> {
        let body = self.program.debug_body?;
        let function =
            crate::value::Function::new("debugString".into(), body, Box::new([]), None, false);
        Some(LazyValue(Lazy::call(
            function,
            self.entry().0,
            place,
            None,
            true,
        )))
    }

    /// The main line the entry's ordered calls are numbered on.
    pub(crate) fn entry_line(&self) -> &Arc<Line> {
        &self.entry_line
    }

    /// How a value from this graph was made, without computing it.
    pub fn identity(&self, value: &LazyValue) -> Identity {
        let hash = self
            .identities
            .of(&value.0, Need::Lazy)
            .expect("a value has an origin");
        Identity::of_hash(&hash)
    }

    /// The value's outer contents, with its parts by how they were made.
    /// Returns `None` until the outer value has been computed.
    pub fn contents_identity(&self, value: &LazyValue) -> Option<Identity> {
        self.identities
            .of(&value.0, Need::Look)
            .map(|hash| Identity::of_hash(&hash))
    }

    /// Tests a fully computed host value against a type of this graph.
    pub fn check_value(&self, value: Value, ty: crate::types::RtType) -> bool {
        eval::computed_fits(self.program(), value, ty)
    }

    /// Check the raw host boundary in one traversal. Only inspect a
    /// marked payload's type after validating the data it holds.
    pub fn accepts_host_value(
        &self,
        value: &Value,
        extern_type: impl Fn(&crate::host::ExternValue) -> bool,
    ) -> bool {
        let mut marks = Vec::new();
        value.check_host_parts(extern_type, |mark| marks.push(mark))
            && marks.into_iter().all(|mark| self.mark_fits(mark))
    }

    /// Whether each marked value in `value`, fully computed, which a host
    /// gives, carries a mark this program declares, with a payload of the
    /// type declared for it. Code relies on a mark's payload having its
    /// type, and a mark from another program, or one made by hand, can
    /// carry another.
    pub fn marks_fit(&self, value: &Value) -> bool {
        value.all_computed_parts(
            |_| true,
            |value| match value {
                Value::Marked(marked) => self.mark_fits(marked),
                _ => true,
            },
        )
    }

    fn mark_fits(&self, marked: &crate::value::Marked) -> bool {
        use crate::types::TypeDefKind;
        use crate::value::MarkId;

        let id = &marked.mark.id;
        let declared = self.program.type_defs().iter().find(|def| {
            matches!(&def.kind,
                TypeDefKind::Distinct(mark) | TypeDefKind::Member { mark, .. }
                if mark == id)
        });
        match (declared, id) {
            (Some(def), _) => self.check_value(marked.value.clone(), def.target.clone()),
            // A member made by constructing it, with no declaration:
            // of an enum this program declares.
            (None, MarkId::Member { family, .. }) => {
                self.program.type_defs().iter().any(
                    |def| matches!(def.kind, TypeDefKind::Enum(declared) if declared == *family),
                )
            }
            (None, MarkId::Distinct(_)) => false,
        }
    }

    pub(crate) fn retain_value(&self, value: Lazy) -> Arc<RetainedAnswer> {
        let key = CallId::new();
        let target = value.downgrade();
        self.retained
            .lock()
            .expect("the table of returned values did not panic")
            .insert(key, value);
        Arc::new(RetainedAnswer {
            key,
            target,
            table: Arc::downgrade(&self.retained),
        })
    }

    /// The issued calls a value of this graph can reach without forcing it.
    pub fn dependencies(&self, value: &crate::LazyValue) -> Vec<crate::CallId> {
        let mut visited = std::collections::HashSet::new();
        let mut values = vec![value.0.clone()];
        let mut calls = Vec::new();
        // Keep visited values alive, so a concurrent run cannot free one
        // and reuse its address for a value we have yet to see.
        let mut held = Vec::new();
        while let Some(value) = values.pop() {
            if !visited.insert(value.address()) {
                continue;
            }
            if let Some(computed) = value.computed() {
                values.extend(computed.parts());
            } else {
                let mut running = None;
                match &*value.lock() {
                    crate::lazy::State::Pending { env, .. } => values.extend(env.iter().cloned()),
                    crate::lazy::State::Coerce { source, .. }
                    | crate::lazy::State::Fold { source, .. } => {
                        values.extend(source.iter().cloned())
                    }
                    crate::lazy::State::Bind { source, object, .. } => {
                        values.extend(source.iter().cloned());
                        values.push(object.clone());
                    }
                    crate::lazy::State::Call {
                        function, inputs, ..
                    } => {
                        values.extend(function.outer().iter().cloned());
                        values.extend(function.this().cloned());
                        values.extend(inputs.as_slice().iter().flatten().cloned());
                    }
                    crate::lazy::State::HostCall { callable, args, .. } => {
                        values.extend(callable.iter().cloned());
                        values.extend(args.iter().map(|(arg, _)| arg.clone()));
                    }
                    crate::lazy::State::Operation { args, .. } => {
                        values.extend(args.iter().map(|arg| arg.0.clone()));
                    }
                    crate::lazy::State::Rest {
                        step: Some(step), ..
                    } => values.extend(step.inputs()),
                    crate::lazy::State::Suspended { work, .. } => {
                        work.dependencies(&mut values, &mut calls)
                    }
                    crate::lazy::State::Running { by, .. } => running = Some(*by),
                    crate::lazy::State::Done => {
                        values.extend(value.computed().into_iter().flat_map(Value::parts))
                    }
                    _ => {}
                }
                if let Some(run) = running
                    && let Some(run) = self.runs().get(&run)
                {
                    if let Some(calling) = &run.calling {
                        calls.push(calling.call);
                    }
                    values.extend(run.waits_for.iter().cloned());
                }
            }
            held.push(value);
        }
        let mut seen = std::collections::HashSet::new();
        calls.retain(|call| seen.insert(*call));
        calls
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

    /// The answer of this unordered call, made if no identical call was made.
    pub(crate) fn unordered(&self, key: CallKey, make: impl FnOnce() -> Lazy) -> Lazy {
        // Held only to look up and insert, which cannot panic, so never
        // poisoned.
        let mut calls = self
            .unordered
            .lock()
            .expect("the table of calls is never poisoned");
        calls.entry(key).or_insert_with(make).clone()
    }

    /// The program's value, computed in full: every field of an object it
    /// gives, however deeply nested, is computed before it returns. The
    /// values it reads are the graph's, so a second call computes again
    /// only the root node, from slots already computed.
    ///
    /// # Errors
    ///
    /// The first error raised while evaluating.
    ///
    /// # Panics
    ///
    /// If the program waits for a result its host gives later, or for a
    /// host's callback answering on another thread: only a [`crate::Run`]
    /// can wait.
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

    /// The message of a thrown error or an error given to `abort`, as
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
            values: self.run_root(fragment).clone(),
        }
    }

    /// Runs `fragment`'s root body, unless it has been run, which makes
    /// its globals. Returns the lazy values of the slots its entry node
    /// reads.
    fn run_root(&self, fragment: FragmentId) -> &Captured {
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

    /// Reads one of the compiler's top-level definition globals. The slot
    /// contains only a closure. Making it captures lazy values, without
    /// requesting the program's entry or forcing any captured value.
    ///
    /// # Panics
    ///
    /// If `index` is outside [`Program::listed_definitions`], or the
    /// checker did not give the definition a closure as its global.
    pub fn definition_entry(self: &Arc<Self>, index: usize) -> LazyValue {
        let global = self.program.listed_definitions()[index].global;
        let value = LazyValue(self.global(global));
        let made = value.value().unwrap_or_else(|| {
            let mut run = crate::Run::for_value(self.clone(), value.clone(), false);
            let crate::RunStop::Finished(Ok(made)) = run.step() else {
                unreachable!("a listed definition's closure needs no host")
            };
            made
        });
        let Value::Function(function) = made else {
            unreachable!("a listed definition is a closure")
        };
        if self.program.body(function.body()).is_method() {
            // As for a direct read in GCSL, putting this value back
            // through a host into an object must not rebind it there.
            return LazyValue::computed(Value::Function(function.kept_own()));
        }
        value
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
                calling: None,
            },
        );
        run
    }

    /// Records that a host's callback is answering `calling` on `run`, or,
    /// if `None`, that it has returned. Wakes the runs that wait, when one
    /// starts, so that a run that waits behind this one reports the call
    /// rather than wait for the host.
    pub(crate) fn calling(&self, run: RunId, calling: Option<Calling>) {
        let mut runs = self.runs();
        let starts = calling.is_some();
        runs.get_mut(&run)
            .expect("a run calls a host while it runs")
            .calling = calling;
        if starts && runs.values().any(|run| run.waits_for.is_some()) {
            self.finished.notify_all();
        }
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
            // runs. A run on it in a host's callback waits for the host,
            // which this run reports rather than blocks behind.
            let mut next = by;
            for _ in 0..runs.len() {
                let Some(run) = runs.get(&next) else {
                    break;
                };
                if let Some(calling) = &run.calling {
                    return Waited::Call(calling.clone());
                }
                let Some(waits_for) = run.waits_for.as_ref() else {
                    break;
                };
                match waits_for.running_by() {
                    Some(run) if run == me => {
                        #[cfg(test)]
                        self.counts[1].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        return Waited::Cycle(waits_for.clone());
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

    /// Waits until a strand has taken up the work of `lazy`, which `me`,
    /// running on this thread, set aside for another run to take up: see
    /// `Machine::hand_over`.
    pub(crate) fn wait_taken(&self, me: RunId, lazy: &Lazy) {
        let mut runs = self.runs();
        // Marked under the table's lock, so that the strand that takes it
        // up wakes this run only once it waits.
        while lazy.wait_taken() {
            runs.get_mut(&me)
                .expect("a run waits while it runs")
                .waits_for = Some(lazy.clone());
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

    #[test]
    fn a_returned_handle_is_released_when_received_or_when_the_pending_answer_drops() {
        let graph = Graph::new(chain(1));
        let (pending, fulfil) = crate::Pending::new();
        fulfil.handle(&graph, crate::LazyValue::computed(Value::Bool(true)));
        assert_eq!(graph.retained.lock().unwrap().len(), 1);
        let Some(crate::operation::Given::Handle(answer, None)) = pending.answer() else {
            panic!("expected the given handle");
        };
        assert!(matches!(
            answer.take().unwrap().computed(),
            Some(Value::Bool(true))
        ));
        assert!(graph.retained.lock().unwrap().is_empty());

        let (pending, fulfil) = crate::Pending::new();
        fulfil.handle(&graph, crate::LazyValue::computed(Value::Bool(false)));
        assert_eq!(graph.retained.lock().unwrap().len(), 1);
        drop(pending);
        assert!(graph.retained.lock().unwrap().is_empty());
    }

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
        // and hands its part of the cycle over; the first takes it up and
        // fails both values, and the second then gives its value's failure.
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

    /// `0 + other`, a value of a fragment built apart, reading `other`, a
    /// global of another, at `at`, with the sum at `at + 10`: or, if
    /// `tried`, `try 0 + other catch -1`, at `at + 20`. The fragment, and the
    /// value's slot.
    fn half_of_a_cycle(at: u32, tried: bool) -> (crate::ir::Part, crate::ir::Slot) {
        use crate::operation::tests::{int, place};
        let mut builder = ProgramBuilder::new();
        let other = builder.external_global();
        let sum = |builder: &mut ProgramBuilder| {
            let zero = int(builder, 0);
            let read = builder.add(NodeKind::Global(other), place(at));
            builder.add(
                NodeKind::Arith(ArithOp::Add, NumKind::Int, zero, read),
                place(at + 10),
            )
        };
        let value = if tried {
            let body = builder.begin_body(0);
            let value = sum(&mut builder);
            builder.set_entry(body, value);
            builder.end_body();
            let catch = builder.begin_body(1);
            let caught = int(&mut builder, -1);
            builder.set_entry(catch, caught);
            builder.end_body();
            builder.add(
                NodeKind::Try(Box::new(crate::ir::TryNode {
                    body,
                    catch: Some(catch),
                })),
                place(at + 20),
            )
        } else {
            sum(&mut builder)
        };
        let slot = builder.slot(value);
        (builder.finish_apart(value).expect("one fragment"), slot)
    }

    /// A program of two values that need each other, `a` and `b`, each in a
    /// fragment of its own, `a` read at 100 and `b` at 200, each in a `try`
    /// if `tried` says so; and a third, `x = try 0 + a catch -1`, read at
    /// 300, a `try` around code that needs a value of the cycle, which is
    /// made outside it. Its globals, `a`, `b` and `x`.
    fn cycle(tried: [bool; 2]) -> (Program, [GlobalId; 3]) {
        let mut builder = ProgramBuilder::new();
        builder.set_error_family(crate::operation::tests::ERROR);
        let globals = [
            builder.external_global(),
            builder.external_global(),
            builder.external_global(),
        ];
        let root = builder.add(NodeKind::Global(globals[0]), span());
        let [(a, a_slot), (b, b_slot), (x, x_slot)] = [
            half_of_a_cycle(200, tried[0]),
            half_of_a_cycle(100, tried[1]),
            half_of_a_cycle(300, true),
        ];
        let linked = [
            (a, a_slot, globals[1]),
            (b, b_slot, globals[0]),
            (x, x_slot, globals[0]),
        ]
        .into_iter()
        .map(|(part, slot, other)| crate::ir::Linked {
            fragment: part.fragment().clone(),
            slot,
            links: Box::new([other]),
        })
        .collect();
        (builder.finish_linked(root, linked), globals)
    }

    /// The outcome of computing `global` of `graph` in full, with its place,
    /// trace and error if it fails.
    fn outcome(graph: &Graph, global: GlobalId) -> String {
        format!("{:?}", Machine::global(graph, global).run())
    }

    /// What computing `a`, `b` and `x` of [`cycle`] gives, in that order,
    /// after the cycle has been entered as `enter` does on `graph`.
    fn after(graph: &Graph, globals: [GlobalId; 3], enter: impl FnOnce(&Graph)) -> [String; 3] {
        enter(graph);
        globals.map(|global| outcome(graph, global))
    }

    #[test]
    fn every_value_of_a_cycle_fails_as_itself_whichever_is_needed_first() {
        // Each value of the cycle fails with "depends on itself", at its
        // own place, with the same trace, and a `try` around its code
        // catches nothing, whether the cycle is entered from `a` or from
        // `b`, on one thread, or from both at once on two; and `x`, whose
        // `try` is around code that needs `a`, fails with `a`'s failure,
        // since `a` is made outside it.
        for tried in [[false, false], [true, false], [false, true], [true, true]] {
            let (program, [a, b, x]) = cycle(tried);
            let program = Arc::new(program);
            let globals = [a, b, x];
            let mut seen = Vec::new();
            for first in [a, b] {
                let graph = Graph::new(program.clone());
                let mut entered = String::new();
                let got = after(&graph, globals, |graph| entered = outcome(graph, first));
                assert_eq!(entered, got[if first == a { 0 } else { 1 }]);
                seen.push(got);
            }
            for _ in 0..50 {
                let graph = Graph::new(program.clone());
                let both = Arc::new(std::sync::Barrier::new(2));
                let begun = std::sync::atomic::AtomicUsize::new(0);
                let made = graph.began.set(Box::new(move || {
                    // Each thread holds once it has begun its own value, so
                    // that both are in the cycle at once.
                    if begun.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 2 {
                        both.wait();
                    }
                }));
                assert!(made.is_ok());
                let got = after(&graph, globals, |graph| {
                    let entered: Vec<String> = std::thread::scope(|scope| {
                        let threads: Vec<_> = [a, b]
                            .map(|global| scope.spawn(move || outcome(graph, global)))
                            .into();
                        threads
                            .into_iter()
                            .map(|thread| thread.join().unwrap())
                            .collect()
                    });
                    assert_eq!(entered, [outcome(graph, a), outcome(graph, b)]);
                });
                let across = graph.counts[1].load(std::sync::atomic::Ordering::Relaxed);
                assert_eq!(across, 1, "one thread found the cycle through the other");
                seen.push(got);
            }
            for got in &seen {
                assert_eq!(got, &seen[0], "tried {tried:?}");
            }
            let [a_got, b_got, x_got] = &seen[0];
            let place = crate::operation::tests::place;
            let at = |base: u32, tried: bool| place(base + if tried { 20 } else { 10 });
            // Each at its own place, needed, around the cycle, by its own
            // code's read of the other.
            for (got, at, reads) in [
                (a_got, at(200, tried[0]), place(200)),
                (b_got, at(100, tried[1]), place(100)),
            ] {
                assert!(
                    got.starts_with("Err(EvalError { kind: DependsOnItself"),
                    "{got}"
                );
                assert!(got.contains(&format!("span: {at:?}")), "{got}");
                assert!(got.contains(&format!("trace: [Value({reads:?})]")), "{got}");
            }
            assert_eq!(x_got, a_got, "x fails with a's failure");
        }
    }

    /// A program of `count` values in a ring, each in a fragment of its
    /// own, each `0 + ` the next, and the last the first; value `i` reads
    /// the next at `400 + 30 * i`, in a `try` if `tried(i)`. The program's
    /// value is the value `entry`. Its globals, in the ring's order.
    fn ring(count: usize, entry: usize, tried: impl Fn(usize) -> bool) -> (Program, Vec<GlobalId>) {
        let mut builder = ProgramBuilder::new();
        builder.set_error_family(crate::operation::tests::ERROR);
        let globals: Vec<GlobalId> = (0..count).map(|_| builder.external_global()).collect();
        let root = builder.add(NodeKind::Global(globals[entry]), span());
        let linked = (0..count)
            .map(|at| {
                let place = u32::try_from(400 + 30 * at).unwrap();
                let (part, slot) = half_of_a_cycle(place, tried(at));
                crate::ir::Linked {
                    fragment: part.fragment().clone(),
                    slot,
                    links: Box::new([globals[(at + 1) % count]]),
                }
            })
            .collect();
        (builder.finish_linked(root, linked), globals)
    }

    #[test]
    fn a_ring_of_values_fails_the_same_however_its_work_is_cut_and_entered() {
        // Under `cut-check`, each evaluation of the program is also made
        // with its strand cut at every value begun, and pieces taken up by
        // other runs, which must give the same failure: so this reaches a
        // cycle found in work set aside and taken up again. Every entry
        // to the ring gives each value the same failure: its own place,
        // and the reads around the ring from it, the last first.
        const COUNT: usize = 12;
        let place = crate::operation::tests::place;
        let tried = |at: usize| at % 3 == 1;
        let mut seen: Option<Vec<String>> = None;
        for entry in 0..COUNT {
            let (program, globals) = ring(COUNT, entry, tried);
            let graph = Graph::new(program);
            let entered = format!("{:?}", graph.evaluate());
            let got: Vec<String> = globals
                .iter()
                .map(|global| outcome(&graph, *global))
                .collect();
            assert_eq!(entered, got[entry], "the program's failure is its value's");
            match &seen {
                Some(seen) => assert_eq!(&got, seen, "entered at {entry}"),
                None => seen = Some(got),
            }
        }
        for (at, got) in seen.unwrap().iter().enumerate() {
            let own = 400 + 30 * at as u32 + if tried(at) { 20 } else { 10 };
            let reads: Vec<String> = (0..COUNT - 1)
                .rev()
                .map(|ahead| {
                    let reader = u32::try_from(400 + 30 * ((at + ahead) % COUNT)).unwrap();
                    format!("Value({:?})", place(reader))
                })
                .collect();
            assert!(got.contains(&format!("span: {:?}", place(own))), "{got}");
            assert!(
                got.contains(&format!("trace: [{}]", reads.join(", "))),
                "{got}"
            );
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

    /// A program whose value is `x`, a slot of its top, which every run
    /// shares, computed as `slow()`; and a host whose callback for `slow`
    /// says it has begun, on `entered`, with the call's id, then waits for
    /// `release` before answering `5`.
    fn slow_call(
        entered: std::sync::mpsc::Sender<crate::CallId>,
        release: std::sync::mpsc::Receiver<()>,
    ) -> (Program, Arc<crate::operation::tests::Host>) {
        use crate::operation::tests::{Host, call, declare, place};
        let mut builder = ProgramBuilder::new();
        let slow = declare(
            &mut builder,
            "slow",
            false,
            vec![],
            crate::types::RtType::Int,
            vec![],
        );
        let made = call(&mut builder, crate::ir::SlotRef::local(slow), &[], 10);
        let x = builder.slot(made);
        let root = builder.add(NodeKind::Load(crate::ir::SlotRef::local(x)), place(20));
        let release = Mutex::new(release);
        let host = Host::new(vec![vec![]], move |call| {
            entered.send(call.id()).unwrap();
            release.lock().unwrap().recv().unwrap();
            crate::RawAnswer::Value(Value::Int(Int::from(5)))
        });
        (builder.finish(root), host)
    }

    /// Steps `run` once, and gives the demand it stops for.
    fn stops_for(run: &mut crate::Run) -> crate::RawDemand {
        match run.step() {
            crate::RunStop::Waiting(mut demands) => {
                assert_eq!(demands.len(), 1);
                demands.pop().unwrap()
            }
            crate::RunStop::Finished(outcome) => panic!("finished with {outcome:?}"),
        }
    }

    /// Steps `run` once, and gives the value it finishes with.
    fn finishes_with(run: &mut crate::Run) -> String {
        match run.step() {
            crate::RunStop::Finished(outcome) => outcome.unwrap().to_string(),
            crate::RunStop::Waiting(demands) => panic!("waits for {demands:?}"),
        }
    }

    #[test]
    fn a_run_reports_a_call_another_thread_is_answering_rather_than_block() {
        let (entered, has_entered) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel();
        let (program, host) = slow_call(entered, released);
        let graph = Arc::new(Graph::with_operations(program, host.clone()));
        std::thread::scope(|scope| {
            let first = scope.spawn({
                let graph = graph.clone();
                move || finishes_with(&mut crate::Run::new(graph))
            });
            let call = has_entered.recv().unwrap();
            // The first run is in the host's callback, computing `x`: the
            // second, needing `x`, stops and reports the call.
            let mut second = crate::Run::new(graph.clone());
            let demand = stops_for(&mut second);
            assert_eq!(demand.call, call);
            assert!(!demand.is_settled());
            release.send(()).unwrap();
            assert_eq!(first.join().unwrap(), "5");
            assert!(demand.is_settled());
            assert_eq!(finishes_with(&mut second), "5");
        });
        assert_eq!(host.calls(), ["slow()"]);
    }

    #[test]
    fn a_run_blocked_behind_another_reports_the_call_it_then_makes() {
        let (entered, has_entered) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel();
        let (program, host) = slow_call(entered, released);
        let graph = Arc::new(Graph::with_operations(program, host));
        // The first run, beginning `x`, holds until the second has blocked
        // waiting for it; only then does it go on into the host's callback.
        let (began, has_begun) = std::sync::mpsc::channel();
        let shared = Arc::downgrade(&graph);
        let made = graph.began.set(Box::new(move || {
            let _ = began.send(());
            let graph = shared.upgrade().expect("the graph is in use");
            while graph.counts[0].load(std::sync::atomic::Ordering::Relaxed) == 0 {
                std::thread::yield_now();
            }
        }));
        assert!(made.is_ok());
        std::thread::scope(|scope| {
            let first = scope.spawn({
                let graph = graph.clone();
                move || finishes_with(&mut crate::Run::new(graph))
            });
            has_begun.recv().unwrap();
            let second = scope.spawn({
                let graph = graph.clone();
                move || {
                    let mut second = crate::Run::new(graph);
                    let demand = stops_for(&mut second);
                    (second, demand)
                }
            });
            let call = has_entered.recv().unwrap();
            let (mut second, demand) = second.join().unwrap();
            assert_eq!(demand.call, call);
            release.send(()).unwrap();
            assert_eq!(first.join().unwrap(), "5");
            assert_eq!(finishes_with(&mut second), "5");
        });
    }

    #[test]
    fn a_run_blocked_behind_another_that_stops_waits_for_the_same_call() {
        use crate::operation::tests::{Deferred, Host, call, declare, place};
        // `let y = read()` and `let x = y + 1`, slots of the program's top,
        // and the program's value `x`; `read` is answered later.
        let mut builder = ProgramBuilder::new();
        let read = declare(
            &mut builder,
            "read",
            false,
            vec![],
            crate::types::RtType::Int,
            vec![],
        );
        let made = call(&mut builder, crate::ir::SlotRef::local(read), &[], 10);
        let y = builder.slot(made);
        let load = builder.add(NodeKind::Load(crate::ir::SlotRef::local(y)), place(20));
        let one = int(&mut builder, 1);
        let sum = builder.add(
            NodeKind::Arith(ArithOp::Add, NumKind::Int, load, one),
            place(30),
        );
        let x = builder.slot(sum);
        let root = builder.add(NodeKind::Load(crate::ir::SlotRef::local(x)), place(40));
        let later = Deferred::new(Host::new(vec![vec![]], |_| {
            crate::RawAnswer::Value(Value::Int(Int::from(1)))
        }));
        let graph = Arc::new(Graph::with_operations(builder.finish(root), later.clone()));
        // The first run, beginning `x`, holds until the second has blocked
        // waiting for it; then it goes on, issues `read`, and stops, setting
        // its work aside in `x` and `y`, which wakes the second.
        let (began, has_begun) = std::sync::mpsc::channel();
        let shared = Arc::downgrade(&graph);
        let made = graph.began.set(Box::new(move || {
            let _ = began.send(());
            let graph = shared.upgrade().expect("the graph is in use");
            while graph.counts[0].load(std::sync::atomic::Ordering::Relaxed) == 0 {
                std::thread::yield_now();
            }
        }));
        assert!(made.is_ok());
        std::thread::scope(|scope| {
            let first = scope.spawn({
                let graph = graph.clone();
                move || {
                    let mut first = crate::Run::new(graph);
                    let demand = stops_for(&mut first);
                    (first, demand)
                }
            });
            has_begun.recv().unwrap();
            let second = scope.spawn({
                let graph = graph.clone();
                move || {
                    let mut second = crate::Run::new(graph);
                    let demand = stops_for(&mut second);
                    (second, demand)
                }
            });
            let (mut first, waited) = first.join().unwrap();
            let (mut second, demand) = second.join().unwrap();
            assert_eq!(demand.call, waited.call);
            assert_eq!(later.give(), 1);
            assert_eq!(finishes_with(&mut first), "2");
            assert_eq!(finishes_with(&mut second), "2");
        });
    }
}
