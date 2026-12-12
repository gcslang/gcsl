//! Calls a program makes to its host.
//!
//! An `extern fn` is a function whose body's entry is a
//! [`NodeKind::Operation`]: a call of it starts a run of that body, which
//! issues the operation to the host, through the [`Issue`] its graph was
//! made with. The host answers at once, on the thread running the strand
//! that issued it. See `docs/design/effects-and-requests.md`, section 3,
//! "Operations".
//!
//! # Issuing a call
//!
//! The inputs of the call are lazy values. The host says, for each
//! parameter of each operation, how far its argument must be computed
//! before the call is issued ([`Need`]), and the strand computes those
//! first, in order. What the host does not ask for is passed to it not
//! computed.
//!
//! - **An unordered call** is issued when its result is first needed, and
//!   two identical calls are one piece of work. The argument keys are
//!   their contents as far as the binding needs, with made fingerprints
//!   at the boundary. The key is independent of any earlier evaluation
//!   beyond the depth the binding needs.
//! - **An ordered call** is never shared, and is numbered on its main line:
//!   the program's top-level line, for the entry's work, whichever request
//!   runs it; otherwise the line of the request running it.
//!
//! The answer of a call is a lazy value of its own, which every identical
//! call shares.
//!
//! # The answer
//!
//! A value answered must be of the operation's declared result type, and
//! an error, or the error of a failure answered, must be one it declares
//! that it throws, whether it is answered at once or later. Each is tested
//! as a value is tested against a type, computing what the test needs of
//! it. A host that answers otherwise has broken the declaration: an abort,
//! which names the operation, and which no `catch` sees.
//!
//! An error fails each call where it is written, in that call's context,
//! with the call's place as its one step. So two identical calls in two
//! `try`s are each caught by their own, though the host was asked once:
//! the answer records the error without failing in its own context, and
//! each call that needs it throws it there.
//!
//! [`NodeKind::Operation`]: crate::ir::NodeKind::Operation

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::{any::Any, fmt, num::NonZeroU64};

use gcsl2_diagnostics::Span;

use crate::error::{EvalError, TraceStep};
use crate::ir::{OpId, Operation};
use crate::lazy::{Lazy, Steps};
use crate::value::Value;

/// What answers a program's operations: the host, as the runtime sees it.
pub trait Issue: Send + Sync {
    /// How far each of `op`'s arguments must be computed before a call of
    /// it is issued: one for each of its parameters, in order. Asked once
    /// for each operation, when a graph is made.
    fn needs(&self, op: OpId) -> Vec<Need>;

    /// Answers `call` at once. Called on the thread running the strand that
    /// issued it.
    fn issue(&self, call: &RawCall<'_>) -> RawAnswer;

    /// The embedding layer can preserve the checked type of a returned
    /// handle. Raw answers have no such evidence by default.
    #[doc(hidden)]
    fn issue_typed(&self, call: &RawCall<'_>) -> (RawAnswer, Option<crate::types::RtType>) {
        (self.issue(call), None)
    }
}

/// How far an argument is computed before its call is issued.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Need {
    /// Not at all: the host is given it as it is.
    Lazy,
    /// Its own value, not its parts.
    Look,
    /// In full, with every part of it.
    Complete,
    /// The container and each list item or object field as indicated.
    Parts(&'static Need),
}

/// A host's answer to a call.
#[derive(Debug)]
pub enum RawAnswer {
    /// The call's result.
    Value(Value),
    /// A lazy result already in this graph.
    Handle(LazyValue),
    /// A member of `Error`, which the call throws.
    Error(Value),
    /// A failure of this program, as a run of the host's own gives it, such
    /// as one that ran a body the call was given: the call fails with it,
    /// keeping its place and trace, with the call's place added as a step.
    /// Its error must be one the operation throws, as for
    /// [`RawAnswer::Error`].
    Failure(EvalError),
    /// A result the host gives later: the strand that needs it stops, and
    /// its run reports that it waits for the call.
    Pending(Pending),
}

/// Identifies a call issued to the host.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct CallId(NonZeroU64);

impl CallId {
    /// A call no other has been or will be.
    pub(crate) fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(
            NonZeroU64::new(NEXT.fetch_add(1, Ordering::Relaxed))
                .expect("fewer than 2 ** 64 calls"),
        )
    }
}

/// A result a host gives later, which it answers a call with. Cheap to
/// clone, and shared between threads.
#[derive(Clone)]
pub struct Pending(Arc<Settle>);

/// The one way to give a [`Pending`] result, from any thread, once.
/// Dropping it without giving one leaves the result pending for ever.
pub struct Fulfil(Weak<Settle>);

impl Pending {
    /// A result to be given later, and the way to give it.
    pub fn new() -> (Pending, Fulfil) {
        let settle = Arc::new(Settle::new());
        let fulfil = Fulfil(Arc::downgrade(&settle));
        (Pending(settle), fulfil)
    }

    /// Associates host metadata with an unfulfilled result. Demands can
    /// read it until the result is given.
    pub fn attach(&self, data: Arc<dyn Any + Send + Sync>) {
        let mut state = self.0.lock();
        if let Settling::Waiting { attachment, .. } = &mut *state {
            *attachment = Some(data);
        }
    }

    /// Whether it has been given.
    pub fn is_settled(&self) -> bool {
        self.0.is_settled()
    }

    /// What it was given, if it has been.
    pub(crate) fn answer(&self) -> Option<Given> {
        self.0.answer()
    }

    pub(crate) fn settle(&self) -> &Arc<Settle> {
        &self.0
    }
}

impl fmt::Debug for Pending {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let given = if self.is_settled() {
            "given"
        } else {
            "not given"
        };
        write!(f, "Pending({given})")
    }
}

impl Fulfil {
    fn give(self, answer: impl FnOnce() -> Given) {
        if let Some(settle) = self.0.upgrade() {
            settle.settle(Some(answer()));
        }
    }

    /// Gives a lazy result of the same graph.
    pub fn handle(self, graph: &crate::Graph, value: LazyValue) {
        self.typed_handle(graph, value, None);
    }

    /// Like `handle`, preserving the checked handle type when known.
    #[doc(hidden)]
    pub fn typed_handle(
        self,
        graph: &crate::Graph,
        value: LazyValue,
        ty: Option<crate::types::RtType>,
    ) {
        self.give(|| Given::Handle(graph.retain_value(value.0), ty));
    }
    /// Gives the result: the call's value.
    pub fn value(self, value: Value) {
        self.give(|| Given::Value(value));
    }

    /// Gives the result: a member of `Error`, which the call throws.
    pub fn error(self, error: Value) {
        self.give(|| Given::Error(error));
    }

    /// Gives the result: a failure of this program, as
    /// [`RawAnswer::Failure`] answers at once. Its error must be one the
    /// operation throws: a host that gives another has broken the
    /// operation's declaration, which aborts, as for an answer given at
    /// once.
    pub fn failure(self, failure: EvalError) {
        self.give(|| Given::Failure(failure));
    }
}

/// What a host gave for a pending result.
#[derive(Clone, Debug)]
pub(crate) enum Given {
    /// The call's value.
    Value(Value),
    /// A lazy result already in the graph.
    Handle(
        Arc<crate::graph::RetainedAnswer>,
        Option<crate::types::RtType>,
    ),
    /// A member of `Error`, which the call throws.
    Error(Value),
    /// A failure, which the call fails with.
    Failure(EvalError),
}

/// Something a run can wait for, which settles once: a pending result,
/// given, or a call a host's callback is answering, answered.
pub(crate) struct Settle {
    state: Mutex<Settling>,
}

enum Settling {
    /// Not settled: what to call when it is, and the ordered call it is
    /// the result of, if it is one, by its line and number.
    Waiting {
        wakes: Vec<Box<dyn FnOnce() + Send>>,
        attachment: Option<Arc<dyn Any + Send + Sync>>,
        order: Option<(Weak<Line>, u64)>,
    },
    /// Settled, with the result given, if it is a result.
    Settled(Option<Given>),
}

impl Settle {
    pub(crate) fn new() -> Self {
        Self {
            state: Mutex::new(Settling::Waiting {
                wakes: Vec::new(),
                attachment: None,
                order: None,
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Settling> {
        // Held only to read or replace the state, which cannot panic, so
        // never poisoned.
        self.state
            .lock()
            .expect("a settling's lock is never poisoned")
    }

    pub(crate) fn is_settled(&self) -> bool {
        matches!(*self.lock(), Settling::Settled(_))
    }

    fn answer(&self) -> Option<Given> {
        match &*self.lock() {
            Settling::Settled(answer) => answer.clone(),
            Settling::Waiting { .. } => None,
        }
    }

    /// Settles it, with `answer`, and calls what waits for it, outside the
    /// lock. Settling it again does nothing. A failure given for an ordered
    /// call is told to its line first, so that a run it wakes finds the
    /// calls after it overtaken.
    pub(crate) fn settle(&self, answer: Option<Given>) {
        let failed = is_failure(answer.as_ref());
        let waiting = {
            let mut state = self.lock();
            if matches!(*state, Settling::Settled(_)) {
                return;
            }
            std::mem::replace(&mut *state, Settling::Settled(answer))
        };
        if let Settling::Waiting {
            wakes,
            attachment,
            order,
        } = waiting
        {
            drop(attachment);
            if failed && let Some((line, number)) = order {
                given_failure(&line, number);
            }
            for wake in wakes {
                wake();
            }
        }
    }

    /// Records that it is the result of the ordered call `number` on
    /// `line`, so that a failure given for it is told to the line when it
    /// is given, or now, if it has been.
    pub(crate) fn watch(&self, line: Weak<Line>, number: u64) {
        let failed = {
            let mut state = self.lock();
            match &mut *state {
                Settling::Waiting { order, .. } => {
                    *order = Some((line, number));
                    return;
                }
                Settling::Settled(answer) => is_failure(answer.as_ref()),
            }
        };
        if failed {
            given_failure(&line, number);
        }
    }

    /// Calls `wake` once it is settled: at once, if it is.
    pub(crate) fn on_settled(&self, wake: Box<dyn FnOnce() + Send>) {
        {
            let mut state = self.lock();
            if let Settling::Waiting { wakes, .. } = &mut *state {
                wakes.push(wake);
                return;
            }
        }
        wake();
    }
}

/// Whether `answer` is a failure a host gave: an error, or a failure. A
/// value that breaks the declaration, or a handle whose value fails, is
/// found to fail only when the step that receives it is taken up.
pub(crate) fn is_failure(answer: Option<&Given>) -> bool {
    matches!(answer, Some(Given::Error(_) | Given::Failure(_)))
}

/// Tells `line`, if it is still in use, that the call `number` on it was
/// given a failure.
fn given_failure(line: &Weak<Line>, number: u64) {
    if let Some(line) = line.upgrade() {
        line.given_failure(number);
    }
}

/// What a run that stopped waits for: a call whose result is not given, or
/// whose callback is still answering it, and what needed it.
#[derive(Clone)]
pub struct RawDemand {
    /// The call.
    pub call: CallId,
    /// Where the operation was called.
    pub place: Span,
    /// What needed its result, innermost first: the steps a failure there
    /// would have in its trace. If the run waits for a value that another
    /// run computes, while that run's callback answers this call on
    /// another thread, the chain goes from the call to this run's own
    /// steps: the other run's steps, from the value to the call, are on
    /// its thread, and are left out.
    pub chain: Vec<TraceStep>,
    pub(crate) settle: Arc<Settle>,
}

impl RawDemand {
    /// Host metadata attached to this pending result, if still unfulfilled.
    pub fn attachment<T: Any + Send + Sync>(&self) -> Option<Arc<T>> {
        let Settling::Waiting { attachment, .. } = &*self.settle.lock() else {
            return None;
        };
        attachment.as_ref()?.clone().downcast().ok()
    }
    /// Whether the call is settled, so that stepping the run again can go
    /// on past it.
    pub fn is_settled(&self) -> bool {
        self.settle.is_settled()
    }

    /// Calls `wake` once the call is settled: at once, if it is. On the
    /// thread that settles it.
    pub fn on_settled(&self, wake: impl FnOnce() + Send + 'static) {
        self.settle.on_settled(Box::new(wake));
    }
}

impl fmt::Debug for RawDemand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RawDemand")
            .field("call", &self.call)
            .field("place", &self.place)
            .field("chain", &self.chain)
            .field("settled", &self.is_settled())
            .finish()
    }
}

/// Preserve the first trace of each call and its place in a stop's
/// report. Small waits need no table. Large ones look up each call once.
pub(crate) struct Demands<'a> {
    output: &'a mut Vec<RawDemand>,
    index: Option<HashSet<CallId>>,
}

impl<'a> Demands<'a> {
    pub(crate) fn new(output: &'a mut Vec<RawDemand>) -> Self {
        Self {
            output,
            index: None,
        }
    }

    pub(crate) fn add(&mut self, call: CallId, demand: impl FnOnce() -> RawDemand) {
        const SEARCHED: usize = 16;
        let fresh = if self.output.len() < SEARCHED {
            self.output.iter().all(|known| known.call != call)
        } else {
            self.index
                .get_or_insert_with(|| self.output.iter().map(|known| known.call).collect())
                .insert(call)
        };
        if fresh {
            self.output.push(demand());
        }
    }
}

/// A call of an operation, as it is issued to the host.
pub struct RawCall<'c> {
    pub(crate) id: CallId,
    pub(crate) op: OpId,
    pub(crate) operation: &'c Operation,
    pub(crate) args: &'c [LazyValue],
    pub(crate) order: Option<Order>,
    pub(crate) place: Span,
    /// What needed it, found from the strand that issued it when asked.
    pub(crate) chain: &'c dyn Fn() -> Vec<TraceStep>,
}

impl RawCall<'_> {
    /// Which call it is, as a demand for its result names it.
    pub fn id(&self) -> CallId {
        self.id
    }

    /// The operation, in its program's table.
    pub fn op(&self) -> OpId {
        self.op
    }

    /// The operation's declaration.
    pub fn operation(&self) -> &Operation {
        self.operation
    }

    /// Its arguments, in the order of the operation's parameters, each
    /// computed as far as [`Issue::needs`] asked.
    pub fn args(&self) -> &[LazyValue] {
        self.args
    }

    /// Its main line and its number on it, if it is ordered.
    pub fn order(&self) -> Option<Order> {
        self.order
    }

    /// Where the call is written.
    pub fn place(&self) -> Span {
        self.place
    }

    /// What needed the call, innermost first: the same steps a failure of
    /// the call would have in its trace.
    pub fn chain(&self) -> Vec<TraceStep> {
        (self.chain)()
    }
}

/// A value of a graph that may not be computed yet.
#[derive(Clone)]
pub struct LazyValue(pub(crate) Lazy);

impl LazyValue {
    /// Binds a method value to its receiver when the value is needed.
    pub fn bind_to(self, receiver: Self, span: Span) -> Self {
        Self(Lazy::bind(self.0, receiver.0, span, None))
    }

    /// Makes a requestable call of a callable and arguments of the same graph.
    pub fn call(self, args: Vec<(Self, crate::types::RtType)>, span: Span) -> Self {
        self.call_as(args, None, span)
    }

    /// A host call through a checked signature, which can retain a
    /// generic function's specific parameter types.
    #[doc(hidden)]
    pub fn call_as(
        self,
        args: Vec<(Self, crate::types::RtType)>,
        instance: Option<Arc<crate::types::RtCallable>>,
        span: Span,
    ) -> Self {
        Self(Lazy::host_call(
            self.0,
            args.into_iter().map(|(arg, ty)| (arg.0, ty)).collect(),
            instance,
            span,
        ))
    }
    /// Wraps a value already computed.
    pub fn computed(value: Value) -> Self {
        Self(Lazy::done(value))
    }

    /// Its value, if it has been computed.
    pub fn value(&self) -> Option<Value> {
        self.0.value()
    }
}

impl fmt::Debug for LazyValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// Where an ordered call is on its main line.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Order {
    /// The main line.
    pub line: LineId,
    /// Its number on the line, from zero, in the order the calls are
    /// issued.
    pub number: u64,
}

/// Identifies a main line: a sequence of ordered calls. Each request has
/// one, for the ordered work it runs of its own; and each load of a
/// program has one for its top-level work, the file run's main line with
/// those of the files it reaches, which every request that runs part of
/// that work numbers its calls on.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct LineId(u64);

/// A main line, which numbers the ordered calls issued on it.
///
/// A program may run ahead of an ordered call that is still pending
/// (Jack's decision 1 on the plan). So the line keeps the steps of ordered
/// code set aside while a call in them was pending, which no `try` catches
/// the failures of, for the run to wait for before it finishes; and, while
/// any call on it is pending, the calls issued after it, so that when one
/// is found to have failed, the calls issued after it, which a host that
/// keeps the order does not perform, are known: those it overtook.
///
/// A call is found to have failed when a host gives it an error or a
/// failure, through the result's [`Settle`], which knows the call's line
/// and number: before the program reaches the step that holds it. A run
/// that would then wait for a call that failure overtook fails as if it
/// had reached the step in order instead (`Machine::overtaken`). A value
/// that breaks the call's declaration, or a handle whose value fails, is
/// found when the step is reached, as a host does not know it failed.
#[derive(Debug)]
pub(crate) struct Line {
    id: LineId,
    steps: Steps,
    record: Mutex<Record>,
}

/// What a line knows of the calls issued on it.
#[derive(Debug, Default)]
struct Record {
    /// Assigned under the same lock as `issued`, so the entries are in
    /// increasing order even when several requests share the entry line.
    next: u64,
    /// The numbers of the calls answered with a pending result that was
    /// not yet received.
    pending: HashMap<u64, CallId>,
    /// The first outstanding failure. An earlier failure overtakes a
    /// later one even if the host has already supplied the later answer.
    /// Once received, no later failure can affect recovery work.
    failed: Option<u64>,
    /// The calls issued while one was pending, by number.
    issued: Vec<(u64, CallId)>,
    /// The calls found overtaken and not yet told.
    overtaken: Vec<CallId>,
    /// Every call found overtaken, told or not.
    overtook: HashSet<CallId>,
}

impl Record {
    /// Records that the calls issued after the call `number` were
    /// overtaken: none of them will be answered by a host that keeps the
    /// order, so none is still pending.
    fn overtake_after(&mut self, number: u64) {
        if self.failed.is_some_and(|failed| failed > number) {
            self.failed = None;
        }
        let first = self.issued.partition_point(|&(n, _)| n <= number);
        for (after, call) in self.issued.drain(first..) {
            self.overtaken.push(call);
            self.overtook.insert(call);
            self.pending.remove(&after);
        }
    }
}

impl Line {
    /// A line no other has been or will be, on which nothing is issued yet.
    pub(crate) fn new() -> Arc<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Arc::new(Self {
            id: LineId(NEXT.fetch_add(1, Ordering::Relaxed)),
            steps: Steps::default(),
            record: Mutex::new(Record::default()),
        })
    }

    /// The place of the next call issued on it, which is `call`: overtaken
    /// at once if a call before it was given a failure that is not yet
    /// received.
    pub(crate) fn next(&self, call: CallId) -> Order {
        let mut record = self.record();
        let number = record.next;
        record.next = number.wrapping_add(1);
        if record.failed.is_some() {
            record.overtaken.push(call);
            record.overtook.insert(call);
        } else if !record.pending.is_empty() {
            record.issued.push((number, call));
        }
        Order {
            line: self.id,
            number,
        }
    }

    /// Records that the call `number` was answered with a pending result.
    pub(crate) fn pending(&self, number: u64, call: CallId) {
        let mut record = self.record();
        // An earlier failure may have overtaken this call while its
        // callback was running. Its result will never be needed.
        if !record.overtook.contains(&call) {
            record.pending.insert(number, call);
        }
    }

    /// Whether a call on it is answered with a pending result that was not
    /// yet received.
    pub(crate) fn has_pending(&self) -> bool {
        !self.record().pending.is_empty()
    }

    /// Records that a host gave the pending call `number` a failure: every
    /// call issued after it was overtaken, as are those issued until it is
    /// received, though the program has not reached the failure yet. A
    /// host that keeps the order knows it now, and performs none of them.
    pub(crate) fn given_failure(&self, number: u64) {
        let mut record = self.record();
        if !record.pending.contains_key(&number) || record.failed.is_some_and(|n| n <= number) {
            return;
        }
        record.overtake_after(number);
        record.failed = Some(number);
    }

    /// Records that the pending result of the call `number` was received,
    /// and whether it failed: if it did, every call issued after it until
    /// now was overtaken.
    pub(crate) fn received(&self, number: u64, failed: bool) {
        let mut record = self.record();
        if record.pending.remove(&number).is_none() {
            return;
        }
        if record.failed == Some(number) {
            record.failed = None;
        }
        if failed {
            record.overtake_after(number);
        }
        if record.pending.is_empty() {
            record.issued.clear();
        }
    }

    /// A failed parallel group abandons the pending ordered work of its
    /// other lines. Unordered work may be shared with unrelated requests.
    pub(crate) fn cancel(&self, branch: &Line) {
        let calls: Vec<_> = branch
            .record()
            .pending
            .drain()
            .map(|(_, call)| call)
            .collect();
        self.record().overtaken.extend(calls);
    }

    /// The calls found overtaken since this was last asked.
    pub(crate) fn overtaken(&self) -> Vec<CallId> {
        std::mem::take(&mut self.record().overtaken)
    }

    /// Whether `call`, issued on it, was found overtaken.
    pub(crate) fn overtook(&self, call: CallId) -> bool {
        self.record().overtook.contains(&call)
    }

    /// The steps it waits for before its run finishes.
    pub(crate) fn steps(&self) -> &Steps {
        &self.steps
    }

    fn record(&self) -> std::sync::MutexGuard<'_, Record> {
        // Held only to read and change the record, which cannot panic, so
        // never poisoned.
        self.record
            .lock()
            .expect("a line's record is never poisoned")
    }
}

/// What makes two unordered calls one: see the module's documentation.
/// The operation and the fingerprints at the depths its binding asks for.
#[derive(PartialEq, Eq, Hash)]
pub(crate) struct CallKey {
    pub(crate) op: OpId,
    pub(crate) args: Box<[crate::identity::Hash]>,
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Mutex;

    use gcsl2_diagnostics::{SourceMap, TextRange, TextSize};

    use super::*;
    use crate::error::{ErrorKind, EvalError};
    use crate::graph::Graph;
    use crate::int::Int;
    use crate::ir::{NodeId, NodeKind, Program, ProgramBuilder, SlotRef, TryNode};
    use crate::run::{Run, RunStop};
    use crate::types::{RtImplicit, RtType};
    use crate::value::MarkId;

    #[test]
    fn a_callback_overtaken_before_it_returns_cannot_reopen_its_wait() {
        let line = Line::new();
        let earlier = CallId::new();
        let first = line.next(earlier).number;
        line.pending(first, earlier);
        let later = CallId::new();
        let second = line.next(later).number;
        line.given_failure(first);
        line.pending(second, later);
        line.received(first, true);
        line.given_failure(second);
        assert!(!line.has_pending());
        line.next(CallId::new());
        assert_eq!(line.overtaken(), [later]);
    }

    /// The place `at` in a file of the tests.
    pub(crate) fn place(at: u32) -> Span {
        thread_local! {
            static FILE: gcsl2_diagnostics::FileId =
                SourceMap::new().add("test", " ".repeat(1_000).as_str());
        }
        Span::new(
            FILE.with(|file| *file),
            TextRange::at(TextSize::new(at), TextSize::new(1)),
        )
    }

    pub(crate) fn int(builder: &mut ProgramBuilder, value: i64) -> NodeId {
        builder.add(NodeKind::Const(Value::Int(Int::from(value))), place(0))
    }

    pub(crate) fn string(builder: &mut ProgramBuilder, text: &str) -> NodeId {
        builder.add(NodeKind::Const(Value::String(text.into())), place(0))
    }

    /// The number of the enum `Error` in the tests' programs.
    pub(crate) const ERROR: u64 = 7;

    /// The type of `Error::Failed`, with any payload.
    pub(crate) fn failed_type() -> RtType {
        RtType::Implicit(Arc::new(RtImplicit {
            family: 0,
            mark: MarkId::Member {
                family: ERROR,
                name: "Failed".into(),
            },
            name: "Error::Failed".into(),
            payload: RtType::Any,
        }))
    }

    /// An `Error::Failed` saying `why`.
    pub(crate) fn failed(why: &str) -> Value {
        crate::error::error_member(ERROR, "Failed", vec![("why", Value::String(why.into()))])
    }

    /// Declares an operation, `test:NAME`, and an `extern fn` of it in the
    /// body being built, whose slot it returns.
    pub(crate) fn declare(
        builder: &mut ProgramBuilder,
        name: &str,
        ordered: bool,
        params: Vec<RtType>,
        result: RtType,
        throws: Vec<RtType>,
    ) -> crate::ir::Slot {
        let inputs = params.len();
        let op = builder.add_operation(Operation {
            name: format!("test:{name}").into(),
            ordered,
            param_names: (1..=params.len())
                .map(|index| index.to_string().into())
                .collect(),
            params,
            result,
            throws,
        });
        let body = builder.begin_body(inputs);
        let inputs = (0..inputs)
            .map(|index| SlotRef::local(builder.input(index)))
            .collect();
        let entry = builder.add(NodeKind::Operation { op, inputs }, place(0));
        builder.set_entry(body, entry);
        builder.end_body();
        let closure = builder.add(
            NodeKind::Closure {
                body,
                up: 0,
                name: name.into(),
                this: None,
            },
            place(0),
        );
        builder.slot(closure)
    }

    /// A call of the function in `callee`, with `args`, written at `at`.
    pub(crate) fn call(
        builder: &mut ProgramBuilder,
        callee: SlotRef,
        args: &[NodeId],
        at: u32,
    ) -> NodeId {
        let args = args
            .iter()
            .map(|arg| Some(SlotRef::local(builder.slot(*arg))))
            .collect();
        let callee = builder.add(NodeKind::Load(callee), place(at));
        builder.add(NodeKind::Call { callee, args }, place(at))
    }

    /// `try BODY catch CAUGHT`, where `body` builds the body in a body of
    /// its own, whose code reads the slots around it one level further
    /// out.
    pub(crate) fn try_catch(
        builder: &mut ProgramBuilder,
        body: impl FnOnce(&mut ProgramBuilder) -> NodeId,
        caught: i64,
    ) -> NodeId {
        let tried = builder.begin_body(0);
        let value = body(builder);
        builder.set_entry(tried, value);
        builder.end_body();
        let catch = builder.begin_body(1);
        let value = int(builder, caught);
        builder.set_entry(catch, value);
        builder.end_body();
        builder.add(
            NodeKind::Try(Box::new(TryNode {
                body: tried,
                catch: Some(catch),
            })),
            place(0),
        )
    }

    /// A list of `items`.
    pub(crate) fn list(builder: &mut ProgramBuilder, items: &[NodeId]) -> NodeId {
        let items = items
            .iter()
            .map(|item| crate::ir::ListSource::Slot(SlotRef::local(builder.slot(*item))))
            .collect();
        builder.add(
            NodeKind::List(crate::ir::ListNode {
                spreads: Vec::new(),
                items,
            }),
            place(0),
        )
    }

    type Answer = dyn Fn(&RawCall<'_>) -> RawAnswer + Send + Sync;

    /// A host that answers with `answer`, and records each call.
    pub(crate) struct Host {
        needs: Vec<Vec<Need>>,
        answer: Arc<Answer>,
        calls: Mutex<Vec<String>>,
    }

    impl Host {
        /// A host whose operations need their arguments as `needs` says,
        /// each operation's in turn, and that answers with `answer`.
        pub(crate) fn new(
            needs: Vec<Vec<Need>>,
            answer: impl Fn(&RawCall<'_>) -> RawAnswer + Send + Sync + 'static,
        ) -> Arc<Self> {
            Arc::new(Self {
                needs,
                answer: Arc::new(answer),
                calls: Mutex::new(Vec::new()),
            })
        }

        /// A host that answers as this one does, with no calls recorded.
        pub(crate) fn again(&self) -> Arc<Self> {
            Arc::new(Self {
                needs: self.needs.clone(),
                answer: self.answer.clone(),
                calls: Mutex::new(Vec::new()),
            })
        }

        /// The calls issued, as `name(args)`, with `#n` for an ordered
        /// call's number, and `_` for an argument not computed.
        pub(crate) fn calls(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl Issue for Host {
        fn needs(&self, op: OpId) -> Vec<Need> {
            self.needs[op.index()].clone()
        }

        fn issue(&self, call: &RawCall<'_>) -> RawAnswer {
            let args: Vec<String> = call
                .args()
                .iter()
                .map(|arg| {
                    arg.value()
                        .map_or_else(|| "_".to_owned(), |v| v.to_string())
                })
                .collect();
            let name = call.operation().name.strip_prefix("test:").unwrap();
            let order = call
                .order()
                .map_or_else(String::new, |order| format!(" #{}", order.number));
            self.calls
                .lock()
                .unwrap()
                .push(format!("{name}({}){order}", args.join(", ")));
            (self.answer)(call)
        }
    }

    /// A host that answers each call as `inner` does, but later: with a
    /// pending result, given only when [`Deferred::give`] is called.
    pub(crate) struct Deferred {
        inner: Arc<Host>,
        kept: Mutex<Vec<(Fulfil, RawAnswer)>>,
    }

    impl Deferred {
        pub(crate) fn new(inner: Arc<Host>) -> Arc<Self> {
            Arc::new(Self {
                inner,
                kept: Mutex::new(Vec::new()),
            })
        }

        /// Gives every result not yet given, and returns how many.
        pub(crate) fn give(&self) -> usize {
            let kept = std::mem::take(&mut *self.kept.lock().unwrap());
            let given = kept.len();
            for (fulfil, answer) in kept {
                match answer {
                    RawAnswer::Value(value) => fulfil.value(value),
                    RawAnswer::Handle(_) => unreachable!("the tests' hosts give raw values"),
                    RawAnswer::Error(error) => fulfil.error(error),
                    RawAnswer::Failure(failure) => fulfil.failure(failure),
                    RawAnswer::Pending(_) => unreachable!("the tests' hosts answer at once"),
                }
            }
            given
        }
    }

    impl Issue for Deferred {
        fn needs(&self, op: OpId) -> Vec<Need> {
            self.inner.needs(op)
        }

        fn issue(&self, call: &RawCall<'_>) -> RawAnswer {
            let answer = self.inner.issue(call);
            let (pending, fulfil) = Pending::new();
            self.kept.lock().unwrap().push((fulfil, answer));
            RawAnswer::Pending(pending)
        }
    }

    /// Steps `run` until it finishes, calling `waiting` with what it waits
    /// for each time it stops. Returns its outcome and how often it
    /// stopped.
    pub(crate) fn drive(
        run: &mut Run,
        mut waiting: impl FnMut(&[RawDemand]),
    ) -> (Result<Value, EvalError>, usize) {
        let mut stops = 0;
        loop {
            match run.step() {
                RunStop::Finished(outcome) => return (outcome, stops),
                RunStop::Waiting(demands) => {
                    assert!(!demands.is_empty(), "a run that waits waits for something");
                    stops += 1;
                    waiting(&demands);
                }
            }
        }
    }

    /// An outcome as the ways of running a program are compared: a value
    /// by its debug form, a failure with its place, its trace and its
    /// error.
    pub(crate) fn compared(outcome: &Result<Value, EvalError>) -> String {
        match outcome {
            Ok(value) => format!("value {value}"),
            Err(error) => format!("failure {error:?}"),
        }
    }

    /// The outcome of a run of `program` with `host`, answered at once,
    /// after checking that a run answered with pending results, given only
    /// once it stops, has the same outcome and issues the same calls.
    pub(crate) fn outcome(program: Program, host: Arc<Host>) -> Result<Value, EvalError> {
        let program = Arc::new(program);
        let graph = Arc::new(Graph::with_operations(program.clone(), host.clone()));
        let (at_once, stops) = drive(&mut Run::new(graph), |_| {
            panic!("a run whose calls are answered at once never waits")
        });
        assert_eq!(stops, 0);
        let later = Deferred::new(host.again());
        let graph = Arc::new(Graph::with_operations(program.clone(), later.clone()));
        let (pending, stops) = drive(&mut Run::new(graph), |demands| {
            assert!(demands.iter().all(|demand| !demand.is_settled()));
            assert!(later.give() > 0, "a run waits for a call issued");
            assert!(demands.iter().all(RawDemand::is_settled));
        });
        assert_eq!(compared(&pending), compared(&at_once), "answered later");
        assert_eq!(
            later.inner.calls(),
            host.calls(),
            "the calls answered later"
        );
        // It stops at most once for each call it issues: more than one when
        // strands of its own find several it needs.
        assert!(stops <= host.calls().len(), "at most a stop for each call");
        let ways = ["the first", "the second"];
        for (way, outcome) in ways.iter().zip(on_threads(&program, &host)) {
            assert_eq!(
                compared(&outcome),
                compared(&at_once),
                "{way} run on threads"
            );
        }
        at_once
    }

    /// The outcomes of two runs of `program` that share its graph, with
    /// `host`'s answers given later: the first steps until it waits; the
    /// second, on a thread of its own, steps once, needing what the first
    /// waits for if it is shared; the results are given from a third
    /// thread; then both go on at once, each on a thread of its own, each
    /// giving the results not yet given when it waits.
    fn on_threads(program: &Arc<Program>, host: &Host) -> [Result<Value, EvalError>; 2] {
        let later = Deferred::new(host.again());
        let graph = Arc::new(Graph::with_operations(program.clone(), later.clone()));
        let mut first = Run::new(graph.clone());
        let first_stop = first.step();
        std::thread::scope(|scope| {
            let (second, second_stop) = scope
                .spawn(|| {
                    let mut second = Run::new(graph.clone());
                    let stop = second.step();
                    (second, stop)
                })
                .join()
                .unwrap();
            scope.spawn(|| later.give()).join().unwrap();
            let later = &later;
            let first = scope.spawn(move || finish(first, first_stop, later));
            let second = scope.spawn(move || finish(second, second_stop, later));
            [first.join().unwrap(), second.join().unwrap()]
        })
    }

    /// Steps `run`, which last stopped with `stop`, until it finishes:
    /// each time it waits, gives every result not yet given, and waits
    /// until one of its demands is settled before stepping it again.
    fn finish(mut run: Run, mut stop: RunStop, later: &Deferred) -> Result<Value, EvalError> {
        loop {
            match stop {
                RunStop::Finished(outcome) => return outcome,
                RunStop::Waiting(demands) => {
                    later.give();
                    let (settled, is_settled) = std::sync::mpsc::channel();
                    for demand in &demands {
                        let settled = settled.clone();
                        demand.on_settled(move || {
                            let _ = settled.send(());
                        });
                    }
                    is_settled.recv().unwrap();
                    stop = run.step();
                }
            }
        }
    }

    fn shown(outcome: Result<Value, EvalError>) -> String {
        match outcome {
            Ok(value) => value.to_string(),
            Err(error) => error.to_diagnostic().message,
        }
    }

    #[test]
    fn an_operation_is_answered_with_a_value() {
        let mut builder = ProgramBuilder::new();
        let read = declare(&mut builder, "read", false, vec![], RtType::Int, vec![]);
        let root = call(&mut builder, SlotRef::local(read), &[], 10);
        let program = builder.finish(root);
        let host = Host::new(vec![vec![]], |_| RawAnswer::Value(Value::Int(Int::from(7))));
        assert_eq!(shown(outcome(program, host.clone())), "7");
        assert_eq!(host.calls(), ["read()"]);
    }

    #[test]
    fn an_operation_no_host_performs_aborts() {
        let mut builder = ProgramBuilder::new();
        let read = declare(&mut builder, "read", false, vec![], RtType::Int, vec![]);
        let root = call(&mut builder, SlotRef::local(read), &[], 10);
        let error = crate::evaluate(builder.finish(root)).unwrap_err();
        assert!(matches!(error.kind, ErrorKind::NoHost { .. }));
        assert!(error.is_abort());
        assert_eq!(error.span, place(10));
        assert_eq!(
            error.to_diagnostic().message,
            "no host performs `test:read`"
        );
    }

    /// A program whose value is `try fail("x") catch 0`, where `fail`
    /// throws what `throws` says, and a host that answers it with an
    /// `Error::Failed`.
    fn failing(throws: Vec<RtType>) -> (Program, Arc<Host>) {
        let mut builder = ProgramBuilder::new();
        builder.set_error_family(ERROR);
        let fail = declare(
            &mut builder,
            "fail",
            false,
            vec![RtType::String],
            RtType::Int,
            throws,
        );
        let root = try_catch(
            &mut builder,
            |builder| {
                let x = string(builder, "x");
                call(builder, SlotRef { up: 1, slot: fail }, &[x], 10)
            },
            0,
        );
        let host = Host::new(vec![vec![Need::Complete]], |_| {
            RawAnswer::Error(failed("it failed"))
        });
        (builder.finish(root), host)
    }

    #[test]
    fn an_error_the_host_answers_is_caught_by_a_try() {
        let (program, host) = failing(vec![failed_type()]);
        assert_eq!(shown(outcome(program, host.clone())), "0");
        assert_eq!(host.calls(), [r#"fail("x")"#]);
    }

    #[test]
    fn an_error_the_host_answers_fails_where_the_call_is_written() {
        let mut builder = ProgramBuilder::new();
        builder.set_error_family(ERROR);
        let fail = declare(
            &mut builder,
            "fail",
            false,
            vec![],
            RtType::Int,
            vec![failed_type()],
        );
        // `let x = fail()`, written at 10, read at 20.
        let made = call(&mut builder, SlotRef::local(fail), &[], 10);
        let x = builder.slot(made);
        let root = builder.add(NodeKind::Load(SlotRef::local(x)), place(20));
        let host = Host::new(vec![vec![]], |_| RawAnswer::Error(failed("it failed")));
        let error = outcome(builder.finish(root), host).unwrap_err();
        assert_eq!(error.kind, ErrorKind::Thrown);
        assert_eq!(error.span, place(10));
        assert_eq!(error.trace, [crate::TraceStep::Value(place(20))]);
        assert_eq!(
            error.error.unwrap().to_string(),
            r#"Error::Failed{ why = "it failed" }"#
        );
    }

    #[test]
    fn an_error_the_operation_does_not_throw_aborts_past_a_try() {
        let (program, host) = failing(vec![]);
        let error = outcome(program, host).unwrap_err();
        assert!(error.is_abort());
        assert_eq!(error.span, place(10));
        let diagnostic = error.to_diagnostic();
        assert_eq!(
            diagnostic.message,
            "the host broke the declaration of `test:fail`"
        );
        assert_eq!(
            diagnostic.primary.message,
            r#"this call was answered with the error `Error::Failed{ why = "it failed" }`, but `test:fail` throws nothing"#
        );
    }

    #[test]
    fn a_value_not_of_the_declared_type_aborts() {
        let mut builder = ProgramBuilder::new();
        let read = declare(&mut builder, "read", false, vec![], RtType::Int, vec![]);
        let root = try_catch(
            &mut builder,
            |builder| call(builder, SlotRef { up: 1, slot: read }, &[], 10),
            0,
        );
        let host = Host::new(vec![vec![]], |_| {
            RawAnswer::Value(Value::String("x".into()))
        });
        let error = outcome(builder.finish(root), host).unwrap_err();
        assert!(error.is_abort());
        assert_eq!(
            error.to_diagnostic().primary.message,
            r#"this call was answered with `"x"`, which is not of the type `Int`"#
        );
    }

    /// A program whose value is a list of calls of the unordered `f`, one
    /// for each argument `args` makes, with a host that answers each with
    /// its argument's debug form.
    fn calls_of_f(need: Need, args: impl FnOnce(&mut ProgramBuilder) -> Vec<NodeId>) -> Arc<Host> {
        let mut builder = ProgramBuilder::new();
        let f = declare(
            &mut builder,
            "f",
            false,
            vec![RtType::Any],
            RtType::String,
            vec![],
        );
        let args = args(&mut builder);
        let calls: Vec<NodeId> = args
            .iter()
            .enumerate()
            .map(|(at, arg)| call(&mut builder, SlotRef::local(f), &[*arg], 10 + at as u32))
            .collect();
        let root = list(&mut builder, &calls);
        let host = Host::new(vec![vec![need]], |call| {
            let shown = call.args()[0]
                .value()
                .map_or("?".to_owned(), |v| v.to_string());
            RawAnswer::Value(Value::String(shown.into()))
        });
        outcome(builder.finish(root), host.clone()).unwrap();
        host
    }

    #[test]
    fn identical_unordered_calls_are_issued_once() {
        let host = calls_of_f(Need::Complete, |builder| {
            let a = string(builder, "a");
            let b = string(builder, "b");
            let a_again = string(builder, "a");
            let lists = [1, 2, 1].map(|n| {
                let item = int(builder, n);
                list(builder, &[item])
            });
            vec![a, b, a_again, lists[0], lists[1], lists[2]]
        });
        assert_eq!(host.calls(), [r#"f("a")"#, r#"f("b")"#, "f([1])", "f([2])"]);
    }

    #[test]
    fn an_int_and_a_float_that_are_equal_are_two_calls() {
        let host = calls_of_f(Need::Complete, |builder| {
            let one = int(builder, 1);
            let float = builder.add(
                NodeKind::Const(Value::Float(crate::Float::new(1.0).unwrap())),
                place(0),
            );
            vec![one, float]
        });
        assert_eq!(host.calls(), ["f(1)", "f(1.0)"]);
    }

    #[test]
    fn arguments_made_alike_are_one_call_without_computing_them() {
        let mut builder = ProgramBuilder::new();
        let f = declare(
            &mut builder,
            "f",
            false,
            vec![RtType::Any],
            RtType::String,
            vec![],
        );
        let a = string(&mut builder, "a");
        let a = builder.slot(a);
        let a_again = string(&mut builder, "a");
        let a_again = builder.slot(a_again);
        let calls: Vec<NodeId> = [a, a, a_again]
            .iter()
            .enumerate()
            .map(|(at, arg)| {
                let callee = builder.add(NodeKind::Load(SlotRef::local(f)), place(0));
                builder.add(
                    NodeKind::Call {
                        callee,
                        args: vec![Some(SlotRef::local(*arg))],
                    },
                    place(10 + at as u32),
                )
            })
            .collect();
        let root = list(&mut builder, &calls);
        let host = Host::new(vec![vec![Need::Lazy]], |_| {
            RawAnswer::Value(Value::String("".into()))
        });
        outcome(builder.finish(root), host.clone()).unwrap();
        assert_eq!(host.calls(), ["f(_)"]);
    }

    #[test]
    fn leaving_a_try_releases_the_ordered_steps_it_ran_ahead_of() {
        for abort in [false, true] {
            let mut builder = ProgramBuilder::new();
            let write = declare(
                &mut builder,
                "write",
                true,
                vec![RtType::Int],
                RtType::Int,
                vec![],
            );
            let root = try_catch(
                &mut builder,
                |builder| {
                    let write = SlotRef { up: 1, slot: write };
                    let arg = int(builder, 1);
                    let first = call(builder, write, &[arg], 10);
                    let step = builder.slot(first);
                    let load = builder.add(NodeKind::Load(SlotRef::local(step)), place(10));
                    let tail = if abort {
                        let stop = string(builder, "stop");
                        builder.add(NodeKind::Abort(stop), place(20))
                    } else {
                        let arg = int(builder, 2);
                        call(builder, write, &[arg], 20)
                    };
                    builder.add(NodeKind::Guarded(vec![load, tail]), place(0))
                },
                0,
            );
            let activations = Arc::new(Mutex::new(Vec::new()));
            let called = activations.clone();
            let host = Host::new(vec![vec![Need::Lazy]], move |call| {
                let context = call.args()[0].0.context().as_ref().expect("inside a try");
                called.lock().unwrap().push(Arc::downgrade(context));
                RawAnswer::Value(Value::from(1))
            });
            let graph = Arc::new(Graph::with_operations(
                builder.finish(root),
                Deferred::new(host),
            ));
            let mut run = Run::new(graph);
            match run.step() {
                RunStop::Finished(Err(error)) if abort => assert!(error.is_abort()),
                RunStop::Waiting(_) if !abort => {}
                _ => panic!("expected to run ahead of the pending write"),
            }
            drop(run);
            let activations = activations.lock().unwrap();
            assert_eq!(activations.len(), if abort { 1 } else { 2 });
            assert!(
                activations.iter().all(|weak| weak.upgrade().is_none()),
                "retained try after abort={abort}"
            );
        }
    }

    #[test]
    fn an_unordered_answer_releases_its_arguments() {
        let mut builder = ProgramBuilder::new();
        declare(
            &mut builder,
            "f",
            false,
            vec![RtType::Int],
            RtType::Int,
            vec![],
        );
        let root = int(&mut builder, 0);
        let host = Host::new(vec![vec![Need::Lazy]], |_| {
            RawAnswer::Value(Value::Int(1.into()))
        });
        let graph = Arc::new(Graph::with_operations(builder.finish(root), host));
        let op = OpId::new(0);
        let arg = LazyValue::computed(Value::Int(0.into()));
        let weak = arg.0.downgrade();
        let key = CallKey {
            op,
            args: Box::new([graph.identities.of(&arg.0, Need::Lazy).unwrap()]),
        };
        let answer = graph.unordered(key, || {
            Lazy::operation(op, Box::new([arg]), place(0), false)
        });
        let mut run = Run::for_value(graph.clone(), LazyValue(answer), false);
        assert!(matches!(run.step(), RunStop::Finished(Ok(Value::Int(_)))));
        assert!(
            weak.upgrade().is_none(),
            "the cached answer no longer needs its argument"
        );
    }

    #[test]
    fn a_host_is_given_its_arguments_as_far_as_it_needs_them() {
        // `g([1 + 1], [1 + 1], [1 + 1])`, needing the first not at all, the
        // second one level and the third in full.
        let mut builder = ProgramBuilder::new();
        let g = declare(
            &mut builder,
            "g",
            false,
            vec![RtType::Any; 3],
            RtType::String,
            vec![],
        );
        let args: Vec<NodeId> = (0..3)
            .map(|_| {
                let one = int(&mut builder, 1);
                let other = int(&mut builder, 1);
                let sum = builder.add(
                    NodeKind::Arith(crate::ir::ArithOp::Add, crate::ir::NumKind::Int, one, other),
                    place(0),
                );
                list(&mut builder, &[sum])
            })
            .collect();
        let root = call(&mut builder, SlotRef::local(g), &args, 10);
        let host = Host::new(vec![vec![Need::Lazy, Need::Look, Need::Complete]], |call| {
            let shown: Vec<String> = call
                .args()
                .iter()
                .map(|arg| match arg.value() {
                    None => "not computed".to_owned(),
                    Some(Value::List(list)) => match list.get(0) {
                        None => "a list of an item not computed".to_owned(),
                        Some(item) => format!("a list of {item}"),
                    },
                    Some(other) => other.to_string(),
                })
                .collect();
            RawAnswer::Value(Value::String(shown.join("; ").into()))
        });
        assert_eq!(
            shown(outcome(builder.finish(root), host)),
            r#""not computed; a list of an item not computed; a list of 2""#
        );
    }

    #[test]
    fn identical_calls_in_two_tries_are_each_caught_by_their_own() {
        let mut builder = ProgramBuilder::new();
        builder.set_error_family(ERROR);
        let fail = declare(
            &mut builder,
            "fail",
            false,
            vec![RtType::String],
            RtType::Int,
            vec![failed_type()],
        );
        let tries: Vec<NodeId> = [1, 2]
            .map(|caught| {
                try_catch(
                    &mut builder,
                    |builder| {
                        let x = string(builder, "x");
                        call(builder, SlotRef { up: 1, slot: fail }, &[x], 10)
                    },
                    caught,
                )
            })
            .into();
        let root = list(&mut builder, &tries);
        let host = Host::new(vec![vec![Need::Complete]], |_| {
            RawAnswer::Error(failed("it failed"))
        });
        assert_eq!(shown(outcome(builder.finish(root), host.clone())), "[1, 2]");
        assert_eq!(host.calls(), [r#"fail("x")"#]);
    }

    #[test]
    fn an_unordered_call_never_needed_is_never_issued() {
        // `let unused = read()`, and the program's value `1`.
        let mut builder = ProgramBuilder::new();
        let read = declare(&mut builder, "read", false, vec![], RtType::Int, vec![]);
        let unused = call(&mut builder, SlotRef::local(read), &[], 10);
        builder.slot(unused);
        let root = int(&mut builder, 1);
        let host = Host::new(vec![vec![]], |_| RawAnswer::Value(Value::Int(Int::from(7))));
        assert_eq!(shown(outcome(builder.finish(root), host.clone())), "1");
        assert!(host.calls().is_empty());
    }

    #[test]
    fn a_run_that_waits_names_the_call_and_what_needed_it() {
        // `let x = read()`, written at 10, and the program's value `x + 1`,
        // reading `x` at 20.
        let mut builder = ProgramBuilder::new();
        let read = declare(&mut builder, "read", false, vec![], RtType::Int, vec![]);
        let made = call(&mut builder, SlotRef::local(read), &[], 10);
        let x = builder.slot(made);
        let load = builder.add(NodeKind::Load(SlotRef::local(x)), place(20));
        let one = int(&mut builder, 1);
        let root = builder.add(
            NodeKind::Arith(crate::ir::ArithOp::Add, crate::ir::NumKind::Int, load, one),
            place(30),
        );
        let issued = Arc::new(Mutex::new(Vec::new()));
        let seen = issued.clone();
        let host = Host::new(vec![vec![]], move |call| {
            seen.lock().unwrap().push(call.id());
            RawAnswer::Value(Value::Int(Int::from(1)))
        });
        let later = Deferred::new(host);
        let graph = Arc::new(Graph::with_operations(builder.finish(root), later.clone()));
        let mut run = Run::new(graph);
        let RunStop::Waiting(demands) = run.step() else {
            panic!("the run waits for `read`");
        };
        assert_eq!(demands.len(), 1);
        assert_eq!(demands[0].call, issued.lock().unwrap()[0]);
        assert_eq!(demands[0].chain, [crate::TraceStep::Value(place(20))]);
        // Stepping again before the result is given stops again, for the
        // same call, which is issued once.
        let RunStop::Waiting(again) = run.step() else {
            panic!("the run still waits");
        };
        assert_eq!(again[0].call, demands[0].call);
        assert_eq!(again[0].chain, demands[0].chain);
        let woken = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let wake = woken.clone();
        demands[0].on_settled(move || wake.store(true, std::sync::atomic::Ordering::Relaxed));
        assert_eq!(later.give(), 1);
        assert!(woken.load(std::sync::atomic::Ordering::Relaxed));
        let RunStop::Finished(outcome) = run.step() else {
            panic!("the run finishes once the result is given");
        };
        assert_eq!(shown(outcome), "2");
        assert_eq!(issued.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_try_waits_for_a_part_of_its_value_that_waits() {
        // `try { { a = fail("x") } } catch 0`: the `try` settles `a`, which
        // can fail, before it chooses a side, and so waits for `fail`'s
        // result, and catches its error, however it is answered.
        let mut builder = ProgramBuilder::new();
        builder.set_error_family(ERROR);
        let fail = declare(
            &mut builder,
            "fail",
            false,
            vec![RtType::String],
            RtType::Int,
            vec![failed_type()],
        );
        let root = try_catch(
            &mut builder,
            |builder| {
                let x = string(builder, "x");
                let made = call(builder, SlotRef { up: 1, slot: fail }, &[x], 10);
                builder.set_fails(made, true);
                let a = builder.slot(made);
                let name: Arc<str> = "a".into();
                builder.add(
                    NodeKind::Object(crate::ir::ObjectNode {
                        shape: Arc::new(crate::value::Shape::new(vec![
                            crate::value::FieldName::named(name.clone(), name),
                        ])),
                        spreads: Vec::new(),
                        fields: vec![crate::ir::FieldSource::Slot(SlotRef::local(a))],
                        keys: Box::default(),
                        dynamic: Vec::new(),
                        definitions: None,
                    }),
                    place(0),
                )
            },
            0,
        );
        let host = Host::new(vec![vec![Need::Complete]], |_| {
            RawAnswer::Error(failed("it failed"))
        });
        assert_eq!(shown(outcome(builder.finish(root), host)), "0");
    }

    /// `link([compile("a"), compile("b"), compile("c")])`, with `compile`
    /// and `link` unordered and needing their arguments in full, and a host
    /// that answers `compile(x)` with `"x.o"` and `link` with its list's
    /// items joined. If `in_slot`, the call is `let x`, read at 30.
    fn link_of_three(in_slot: bool) -> (Program, Arc<Host>) {
        let mut builder = ProgramBuilder::new();
        let compile = declare(
            &mut builder,
            "compile",
            false,
            vec![RtType::String],
            RtType::String,
            vec![],
        );
        let link = declare(
            &mut builder,
            "link",
            false,
            vec![RtType::List(Arc::new(RtType::String))],
            RtType::String,
            vec![],
        );
        let objects: Vec<NodeId> = ["a", "b", "c"]
            .iter()
            .enumerate()
            .map(|(at, source)| {
                let source = string(&mut builder, source);
                call(
                    &mut builder,
                    SlotRef::local(compile),
                    &[source],
                    10 + at as u32,
                )
            })
            .collect();
        let objects = list(&mut builder, &objects);
        let mut root = call(&mut builder, SlotRef::local(link), &[objects], 20);
        if in_slot {
            let x = builder.slot(root);
            root = builder.add(NodeKind::Load(SlotRef::local(x)), place(30));
        }
        let host = Host::new(vec![vec![Need::Complete]; 2], |call| {
            let text = |value: &Value| match value {
                Value::String(text) => text.to_string(),
                _ => unreachable!("the program gives strings"),
            };
            let made = match &call.args()[0].value().unwrap() {
                Value::List(objects) => objects
                    .finished()
                    .unwrap()
                    .iter()
                    .map(|object| text(object.computed().unwrap()))
                    .collect::<Vec<_>>()
                    .join(" "),
                source => format!("{}.o", text(source)),
            };
            RawAnswer::Value(Value::String(made.into()))
        });
        (builder.finish(root), host)
    }

    #[test]
    fn a_run_reports_every_call_its_arguments_wait_for_at_once() {
        // Found on the run's own strand, and the second time, in the work
        // of `x`, set aside.
        for in_slot in [false, true] {
            reports_every_call_its_arguments_wait_for(in_slot);
        }
    }

    fn reports_every_call_its_arguments_wait_for(in_slot: bool) {
        let (program, host) = link_of_three(in_slot);
        let later = Deferred::new(host.again());
        let graph = Arc::new(Graph::with_operations(program, later.clone()));
        let mut run = Run::new(graph);
        let RunStop::Waiting(demands) = run.step() else {
            panic!("the run waits for the three calls of `compile`");
        };
        assert_eq!(demands.len(), 3);
        assert_eq!(
            later.inner.calls(),
            [r#"compile("a")"#, r#"compile("b")"#, r#"compile("c")"#]
        );
        // Each demand is for another of them, and says what needed it: the
        // call of `link`, as a failure of it would, though two were found
        // on strands of their own.
        let mut calls: Vec<CallId> = demands.iter().map(|demand| demand.call).collect();
        calls.dedup();
        assert_eq!(calls.len(), 3);
        let mut chain = vec![crate::TraceStep::Call(place(20))];
        if in_slot {
            chain.push(crate::TraceStep::Value(place(30)));
        }
        for demand in &demands {
            assert_eq!(demand.chain, chain);
        }
        // Stepped again before any is given, it stops again for all three.
        let RunStop::Waiting(again) = run.step() else {
            panic!("the run still waits");
        };
        let calls = |demands: &[RawDemand]| -> Vec<CallId> {
            demands.iter().map(|demand| demand.call).collect()
        };
        assert_eq!(calls(&again), calls(&demands));
        for demand in &again {
            assert_eq!(demand.chain, chain, "the chain found the second time");
        }
        assert_eq!(later.give(), 3);
        let RunStop::Waiting(last) = run.step() else {
            panic!("the run waits for `link`");
        };
        assert_eq!(last.len(), 1);
        assert_eq!(later.give(), 1);
        let RunStop::Finished(outcome) = run.step() else {
            panic!("the run finishes");
        };
        assert_eq!(shown(outcome), r#""a.o b.o c.o""#);
        // The same as when every call is answered at once, and on threads.
        assert_eq!(
            shown(outcome_of(link_of_three(in_slot))),
            r#""a.o b.o c.o""#
        );
    }

    /// The failure of a run of a program of its own: `let x = fail()`,
    /// written at 10, read at 20, which the host answers with an
    /// `Error::Failed`.
    fn failure_of_another_run() -> EvalError {
        let mut builder = ProgramBuilder::new();
        builder.set_error_family(ERROR);
        let fail = declare(
            &mut builder,
            "fail",
            false,
            vec![],
            RtType::Int,
            vec![failed_type()],
        );
        let made = call(&mut builder, SlotRef::local(fail), &[], 10);
        let x = builder.slot(made);
        let root = builder.add(NodeKind::Load(SlotRef::local(x)), place(20));
        let host = Host::new(vec![vec![]], |_| RawAnswer::Error(failed("inside")));
        let failure = outcome(builder.finish(root), host).unwrap_err();
        assert_eq!(failure.span, place(10));
        assert_eq!(failure.trace, [crate::TraceStep::Value(place(20))]);
        failure
    }

    /// `let y = sealed()`, written at 30, and the program's value `y`, read
    /// at 40, or, if `caught`, `try sealed() catch 0`, with `sealed` declared
    /// to throw `Error::Failed` if `declared`, and nothing if not; and its
    /// outcome when `sealed` is answered with the failure of another run, at
    /// once, later and on threads, as [`outcome`] compares them.
    fn given_a_failure(caught: bool, declared: bool) -> Result<Value, EvalError> {
        let mut builder = ProgramBuilder::new();
        builder.set_error_family(ERROR);
        let throws = if declared {
            vec![failed_type()]
        } else {
            vec![]
        };
        let sealed = declare(&mut builder, "sealed", false, vec![], RtType::Int, throws);
        let root = if caught {
            try_catch(
                &mut builder,
                |builder| {
                    call(
                        builder,
                        SlotRef {
                            up: 1,
                            slot: sealed,
                        },
                        &[],
                        30,
                    )
                },
                0,
            )
        } else {
            let made = call(&mut builder, SlotRef::local(sealed), &[], 30);
            let y = builder.slot(made);
            builder.add(NodeKind::Load(SlotRef::local(y)), place(40))
        };
        let failure = failure_of_another_run();
        let host = Host::new(vec![vec![]], move |_| RawAnswer::Failure(failure.clone()));
        outcome(builder.finish(root), host)
    }

    #[test]
    fn a_failure_given_as_a_result_keeps_its_trace_and_is_caught() {
        let error = given_a_failure(false, true).unwrap_err();
        // Where the other run failed, what needed it there, then the call
        // given it, and what needed that here.
        assert_eq!(error.span, place(10));
        assert_eq!(
            error.trace,
            [
                crate::TraceStep::Value(place(20)),
                crate::TraceStep::Call(place(30)),
                crate::TraceStep::Value(place(40)),
            ]
        );
        assert_eq!(
            error.error.unwrap().to_string(),
            r#"Error::Failed{ why = "inside" }"#
        );
        assert_eq!(shown(given_a_failure(true, true)), "0");
    }

    #[test]
    fn a_failure_given_as_a_result_whose_error_the_operation_does_not_throw_aborts() {
        // A host that gives a failure as the result of an operation that
        // does not throw its error has broken the declaration, at once or
        // later, and no `try` sees it.
        for caught in [false, true] {
            let error = given_a_failure(caught, false).unwrap_err();
            assert!(error.is_abort());
            assert_eq!(error.span, place(30));
            assert_eq!(
                error.to_diagnostic().primary.message,
                r#"this call was answered with the error `Error::Failed{ why = "inside" }`, but `test:sealed` throws nothing"#
            );
        }
    }

    /// [`outcome`] of a program and its host.
    fn outcome_of((program, host): (Program, Arc<Host>)) -> Result<Value, EvalError> {
        outcome(program, host)
    }

    #[test]
    fn a_call_says_what_needed_it() {
        // `let x = read()`, written at 10, and the program's value `x + 1`,
        // reading `x` at 20.
        let mut builder = ProgramBuilder::new();
        let read = declare(&mut builder, "read", false, vec![], RtType::Int, vec![]);
        let made = call(&mut builder, SlotRef::local(read), &[], 10);
        let x = builder.slot(made);
        let load = builder.add(NodeKind::Load(SlotRef::local(x)), place(20));
        let one = int(&mut builder, 1);
        let root = builder.add(
            NodeKind::Arith(crate::ir::ArithOp::Add, crate::ir::NumKind::Int, load, one),
            place(30),
        );
        let seen = Arc::new(Mutex::new(None));
        let saw = seen.clone();
        let host = Host::new(vec![vec![]], move |call| {
            *saw.lock().unwrap() = Some((call.place(), call.chain()));
            RawAnswer::Value(Value::Int(Int::from(1)))
        });
        assert_eq!(shown(outcome(builder.finish(root), host)), "2");
        let (at, chain) = seen.lock().unwrap().take().unwrap();
        assert_eq!(at, place(10));
        assert_eq!(chain, [crate::TraceStep::Value(place(20))]);
    }
}
