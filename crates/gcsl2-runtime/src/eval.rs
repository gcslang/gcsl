//! Running a program.
//!
//! The evaluator is a machine with two explicit stacks: work still to do,
//! and values computed so far. It never recurses, so the depth of a program
//! is limited by memory, not by the thread's stack, and its whole state is
//! data. That is what will let an evaluation pause on a value that is not
//! ready yet, such as a host's pending result, and resume later on any
//! thread.
//!
//! Evaluation is demand-driven: a node's operands are evaluated because the
//! node needs their values, and `and`, `or` and chains of comparisons only
//! evaluate a later operand if the result still depends on it. Bindings,
//! fields and list items are lazier still: each is a [`Lazy`], computed the
//! first time something needs it and never again, so a value nobody needs
//! is never computed at all.
//!
//! Comparing lists, and looking for an item in one, compute items only as
//! far as the answer needs: the first difference decides. A test of a
//! value against a type held as a value is made a step at a time too,
//! computing what it needs of the value however deep it goes.
//!
//! A call starts a run of the function's body, with its arguments as the
//! run's first slots, and evaluates the body's entry node; the call's
//! value is that node's. Calls nest at most [`MAX_CALL_DEPTH`] deep, so a
//! function that calls itself without end aborts rather than using all the
//! memory there is. A value that needs itself fails.
//!
//! # Failure
//!
//! A failure unwinds the task stack, without recursing, to the `try` that
//! catches it: the innermost one still running in the context of the code
//! that failed, which is where that code is written (see [`crate::lazy`]).
//! Each value whose computation it abandons on the way remembers the
//! failure, and the trace records what needed each. An abort unwinds past
//! every `try`.
//!
//! A `try` runs its body, then settles its result: it computes the parts
//! of the result that its body made and that can fail, as the checker
//! marks them, so that a failure in them is caught while the `try` still
//! can. Then it gives its body's value, or its `catch`'s. A part whose
//! computation waits for a host is waited for, as any other.
//!
//! # Waiting
//!
//! A strand that needs a result a host has not given yet, or a value whose
//! work waits for one, or a value a run on another thread computes while a
//! host's callback answers it, cannot go on. The task that finds this
//! pushes the task that needs the value again, and the strand stops: it is
//! cut at every value it is computing ([`Machine::cut`]), each value
//! keeping its own work, whose top task says what it waits for, and what
//! is left is given back to its [`crate::Run`]. A strand that later needs
//! one of those values takes its work up, once the chain of values each
//! waiting for the next ends at a result given ([`Machine::follow`]).
//!
//! This relies on one rule: forcing a value is the last thing any task
//! does, so that a task stopped there is the task that forces it again.
//! Every caller of [`Machine::force_at`] keeps to it.
//!
//! A strand that stops says what it will certainly need when it goes on:
//! the parts of a value it is computing in full, and the arguments a host
//! needs before it issues a call ([`Needed`]). Its run computes those on
//! strands of their own: see [`crate::run`].
//!
//! # Ordered calls
//!
//! Ordered code is lowered to steps of a block, [`NodeKind::Guarded`], each
//! a slot the block computes, in the order written, before it gives its
//! value, which does not use theirs. A program may run ahead of an ordered
//! call that is still pending (Jack's decision 1 on the plan). So when an
//! ordered call is answered with a pending result not given yet, and the
//! strand is computing a step of a block with nothing left to do in that
//! step but to give the call's result as the step's, the strand does not
//! stop: the step's work is set aside in its value, as a strand that waits
//! is cut, the block is given a placeholder for the step's value, and the
//! block goes on, issuing the ordered calls written after it.
//!
//! "Nothing left to do" keeps the main line's numbers in the order the
//! calls are written: a step that would issue another ordered call once the
//! result is given, such as one that adds the results of two calls, or a
//! loop that calls once in each iteration, is not run ahead of, and the
//! strand waits there as for any result. Whether a step is one is known
//! only from the tasks between it and the call, so a step not run ahead of
//! costs only waiting sooner than the program might.
//!
//! The step set aside is added to those of the `try` that catches its
//! failures, or, if none does, to those of the run's main line. A `try`
//! waits for its steps before it finishes, and so does a run before it
//! gives its value, so that a call's failure is caught by the `try` it is
//! written in, however late it arrives. A failure that reaches a `try`
//! with steps set aside, or the end of a run, waits for them first too,
//! and if one of them fails, that failure is the one caught, or the run's:
//! the step was written first. An abort waits for nothing.

mod data;
mod equality;
mod explain;
mod fold;
mod host;
mod inspect;
mod inspect_types;
mod joined;
mod keys;
mod lists;
mod parallel;
mod show;
mod slices;
pub(crate) use slices::SteppedSlice;
mod testing;
mod text;

pub(crate) use equality::values_equal;
use equality::{Contains, Equal};
pub(crate) use fold::Fold;
use show::Showing;
use testing::TypeTesting;
pub(crate) use testing::computed_fits;

use std::cmp::Ordering;
use std::sync::{Arc, Weak};

use gcsl2_diagnostics::Span;

use crate::error::{ArithError, ErrorKind, EvalError, Sequence, TraceStep};
use crate::float::Float;
use crate::graph::{Graph, Waited};
use crate::int::Int;
use crate::ir::{
    ArithOp, ArmTest, BodyId, CmpKind, CmpOp, Coercion, ContainsKind, Dynamic, ExitKind,
    FieldSource, Fragment, FragmentId, Iterate, JoinKind, ListSource, NodeId, NodeKind, NumKind,
    OpId, Program, Slot, SlotRef, TypeTest,
};
use crate::key::{Key, KeyFilter};
use crate::lazy::{
    Activation, CallInputs, Captured, Code, Context, Env, Lazy, RunId, State, capture, catcher,
    entered_outside, within,
};
use crate::operation::{CallId, Demands, Given, Line, Need, Pending, RawDemand, Settle};
use crate::profile::{EvaluationEvent, EvaluationProfile};
use crate::types::RtType;
use crate::value::{
    Cursor, FieldName, Function, Gathered, List, Marked, Next, Object, Range, Shape, Value,
};

/// Evaluates `program`, and computes its value in full: every field of an
/// object it gives, however deeply nested, is computed before it returns.
///
/// # Errors
///
/// The first error raised while evaluating.
pub fn evaluate(program: impl Into<Arc<Program>>) -> Result<Value, EvalError> {
    Graph::new(program).evaluate()
}

/// Whether two evaluations had the same outcome: the same value, as its
/// debug form shows it, or the same failure, with the same trace.
#[cfg(feature = "cut-check")]
pub(crate) fn same_outcome(a: &Result<Value, EvalError>, b: &Result<Value, EvalError>) -> bool {
    match (a, b) {
        (Ok(a), Ok(b)) => a.to_string() == b.to_string(),
        (Err(a), Err(b)) => format!("{a:?}") == format!("{b:?}"),
        _ => false,
    }
}

/// The message of a thrown error or an error given to `abort`, as its
/// `message()` method gives it, reading `graph`'s values: `None` if the
/// program has no way to give it, or giving it fails.
pub(crate) fn message(graph: &Graph, error: &EvalError) -> Option<String> {
    let program = &**graph.program();
    let (fragment, body) = program.message_body()?;
    let value = *error.error.clone()?;
    let entry = program.fragment(fragment).body(body).entry_node()?;
    let give = |graph: &Graph, cutting: bool| {
        let (_, env) = run(
            program,
            fragment,
            body,
            vec![Some(Lazy::done(value.clone()))],
            &[],
            &None,
        );
        let strand = Strand {
            tasks: vec![Task::Complete, Task::Eval(entry)],
            values: Vec::new(),
            envs: vec![env],
            calls: 0,
            context: None,
            entry: Weak::new(),
        };
        match Machine::resume(graph, strand, Line::new(), cutting).run_until_stopped() {
            Stopped::Finished(Ok(Value::String(text))) => Some(text.to_string()),
            Stopped::Waiting(strand, ..) => {
                strand.abandon();
                None
            }
            _ => None,
        }
    };
    // As for `Graph::evaluate`, the plain run on a graph of its own.
    #[cfg(feature = "cut-check")]
    return cut::compare(
        |cutting| {
            if cutting {
                give(graph, true)
            } else {
                give(&Graph::new(graph.program().clone()), false)
            }
        },
        Option::eq,
        |message| format!("{message:?}"),
    );
    #[cfg(not(feature = "cut-check"))]
    give(graph, false)
}

/// How many steps a failure's trace records: past this, its message would
/// be too long to read, and recording more would only cost.
const MAX_TRACE: usize = 32;

enum Task {
    /// Compute the value on the top of the value stack in full, leaving it
    /// there.
    Complete,
    /// Take the value on the top of the value stack off, unused.
    Discard,
    /// Issue the call of the operation node `NodeId`, written at the span,
    /// whose arguments are computed as far as its host needs them.
    Issue(NodeId, Span),
    /// Take whether the host's answer to a call of `op`, written at
    /// `place`, fits its declaration off the value stack, and the answer
    /// under it: give a value, throw an error, or abort if it does not
    /// fit. `error` says whether the answer is an error, and `failure`, if
    /// it is the error of a failure the host gave, the failure.
    Answered {
        op: OpId,
        place: Span,
        error: bool,
        failure: Option<Box<EvalError>>,
    },
    /// Take the result a host gave later for call `call` of `op`, written
    /// at `place`, and test it as an answer. The top task of the work of a
    /// call's answer that waits for the result: the work is taken up only
    /// once the result is given. `order` is the call's, if it is ordered.
    Receive {
        op: OpId,
        place: Span,
        call: CallId,
        pending: Pending,
        order: Option<(Weak<Line>, u64)>,
    },
    /// Compute a lazy value in full.
    CompleteLazy(Lazy),
    /// Every part of this container was computed successfully.
    MarkComplete(Lazy),
    /// Prepare a list or object, and its parts to the requested depth.
    Prepare(Lazy, &'static Need),
    /// Prepare the container's parts, leaving the container on the stack.
    PrepareParts(&'static Need),
    /// Compute a lazy value one level, for what computing it does, and
    /// take it off again: an argument its host needs looked at, or a step
    /// of ordered code set aside, which a `try` or a run waits for. The
    /// code at the span, if one is given, needed it. If the `bool` says,
    /// as for a host's look, a list's length is found too: looking at a
    /// list includes how many items it has.
    Look(Lazy, Option<Span>, bool),
    /// Find the length of the list on the top of the value stack, if it is
    /// a list whose length is not known, leaving it there.
    Finish,
    /// Move the cursor to the position, or to the end of its list if that
    /// is sooner, computing the rests on the way and no item.
    Reach(Cursor, usize),
    /// Start a list's rest, or retry after its source became ready.
    Rest(crate::rest::Step, Span),
    /// Use the pair or end marker the iterator just returned.
    Pulled(Function, Span),
    /// Resume a filter after computing its source or testing an item.
    Filter(Cursor, Function, Option<Lazy>, Span),
    /// Resume skipping to the start of a list window.
    Window(Cursor, usize, Option<usize>, Span),
    /// Resume collecting a chunk or sliding window.
    Chunks(Box<lists::ChunkWork>),
    /// Go on finding two lists' lengths, to compare them.
    EqualLengths(Box<lists::EqualLengths>),
    /// Compute a node that is a step of a block, not its value: the block
    /// does not use what it gives. A step that reads a slot is a step of
    /// ordered code the strand can run ahead of: see "Ordered calls" in
    /// the module's documentation.
    Step(NodeId),
    /// Continue a group or accept one branch's outer value.
    Parallel(Box<parallel::Group>),
    Branch(Box<parallel::Group>),
    /// Run this cleanup on either exit path. A cleanup that fails while
    /// unwinding cannot discard the original failure.
    Deferred(Cleanup),
    Cleaning(Cleanup, Option<(Arc<EvalError>, Context)>),
    /// Compute in full the value on the top of the value stack, taking it
    /// off.
    CompletePopped(Lazy),
    /// Record the value on the top of the value stack as a lazy value's.
    /// If a failure unwinds past this, the lazy value failed, and the code
    /// at `need`, if one is given, needed it.
    ///
    /// The tasks above it, and the values and environments above the
    /// heights it records, are the work of computing the value: where the
    /// work of a value that waits can be cut from the strand.
    Fill {
        lazy: Lazy,
        need: Option<Span>,
        /// How many values there were when it was pushed.
        values: u32,
        /// How many environments there were when it was pushed.
        envs: u32,
        /// Whether the value is a step of a block, forced by [`Task::Step`].
        step: bool,
    },
    /// Go back to running in this context, after computing a value made
    /// in another.
    Restore(Context),
    /// Wait for the file's ordered steps before publishing its result.
    EndEntry(Arc<crate::lazy::Steps>),
    /// Restore the entry's steps after taking up a piece of another strand.
    RestoreEntry(Weak<crate::lazy::Steps>),
    /// Below a step set aside whose call was given a failure, which the
    /// strand computes before it would wait for a call that failure
    /// overtook: see [`Machine::overtaken`]. Nothing, if the step does not
    /// fail; if it does, the strand gives up the work above `awaiter`, which
    /// waits for the step, and fails there, as if it had waited for the
    /// step in order. `values` is how many values there were below it.
    Overtaking {
        awaiter: Awaiter,
        values: usize,
    },
    /// Finish a `try` whose result is on the top of the value stack, and
    /// which has settled it, once the steps it waits for have finished. A
    /// failure that unwinds to this is caught here if it is this `try`'s.
    TryEnd(Box<TryFrame>),
    /// Go on unwinding a failure that reached a `try` which waited, first,
    /// for its steps set aside: they have finished. If one fails instead,
    /// its failure unwinds to this, which is then the `try`'s end, as
    /// [`Task::TryEnd`] is.
    Unwinding(Box<Unwinding>),
    /// Compute the parts of the value on the top of the value stack that
    /// the `try` running in the activation made and that can fail, leaving
    /// the value there.
    Settle(Arc<Activation>),
    /// Compute the parts of a value that the `try` made and that can fail.
    SettleValue(Arc<Activation>, Value),
    /// Compute a lazy value if the `try` made it and it can fail, and then
    /// the parts of its value that can.
    SettleLazy(Arc<Activation>, Lazy),
    /// Settle the value on the top of the value stack, taking it off.
    SettlePopped(Arc<Activation>),
    /// Fail again with the failure a value remembers, which is handled in
    /// the context the value was made in.
    Rethrow(Arc<EvalError>, Context),
    /// Push a lazy value, after computing it if it has not been.
    Force(Lazy),
    /// An initializer that only reads its single capture. Keep the
    /// source of the read, as for a load in a full environment.
    LoadCaptured(SlotRef, Lazy, Span),
    /// Run a range reduction after computing its initial value.
    Fold(Arc<Fold>),
    /// Check an answer given as a handle after its own value is known.
    TestHandleAnswer(OpId, Span, bool),
    /// Record on the line that issued it that the pending result of ordered
    /// call number `u64`, given as a handle, was received: failed if a
    /// failure unwinds past this, and not if this is reached.
    Received(Weak<Line>, u64),
    /// Calls the callable on the value stack with arguments from a host.
    CallFromHost(
        Box<[(Lazy, RtType)]>,
        Option<Arc<crate::types::RtCallable>>,
        Span,
    ),
    /// Starts a host call after checking its argument types.
    StartHostCall(Box<HostCall>),
    /// Push a lazy value whose work was set aside, after taking the work
    /// up: the top task of a piece of work cut from a strand, which needs
    /// the value above it. The code at the span, if one is given, needed
    /// it, and the flag says whether as a step, as for [`Task::Fill`].
    Resume(Lazy, Option<Span>, bool),
    /// Return to the code that ran before the current code.
    Leave,
    /// Take the object on the top of the value stack and push the value of
    /// its field at an index.
    GetField(u32),
    /// Compute a node's value and push it.
    Eval(NodeId),
    /// Apply a node's operation to its operands' values, which are on the
    /// top of the value stack.
    Apply(NodeId),
    /// Validate a complete document, then assemble it around checked
    /// constructor calls on this strand.
    DecodeData(Span),
    ConstructData(Span),
    ResumeData(Box<data::Plan>),
    /// Apply after reaching the end of a list. The preceding `Reach`
    /// finished the walk, so there is no need to seek the end again.
    ApplyReached(NodeId),
    /// Finish an `And` or `Or` whose first operand's value is on the top of
    /// the value stack: push the result, or evaluate the second operand.
    Choose(NodeId),
    /// Make comparison `i` of a chain, between operands `i - 1` and `i`,
    /// whose values are on the top of the value stack: stop if it is false,
    /// or go on to the next.
    ChainStep(NodeId, usize),
    /// Take an index and the list under it off the value stack, and push
    /// the list's item at that index, which node `NodeId` reads.
    GetItem(NodeId),
    /// Take two values off the value stack and compare them for equality,
    /// as node `NodeId` asks.
    Equality(NodeId),
    /// Compare the last pair, then the rest, and push whether all are
    /// equal, or the opposite if negated.
    Equal(Equal),
    /// Take the values of the last pair off the value stack and compare
    /// them, then go on with the rest.
    EqualStep(Equal),
    /// Take a list and a value off the value stack and look for the value
    /// in the list, as node `NodeId` asks.
    Contains(NodeId),
    /// Take the value on the top of the value stack and push an object of
    /// the fields a spread of it adds, as a `SpreadItems` node does.
    SpreadItems,
    /// Compute the next item of a list a block spreads, unless there are no
    /// more.
    SpreadNext(Box<Merge>),
    /// Take the next item of a list a block spreads, computed, off the
    /// value stack, and add its fields.
    SpreadStep(Box<Merge>),
    /// Compare the item at `index` with the value looked for, unless there
    /// are no more.
    ContainsNext(Contains),
    /// Take whether the item at `index` equals the value looked for off
    /// the value stack, and stop or go on.
    ContainsCheck(Contains),
    /// Start the loop node `NodeId` asks for, taking what it iterates off
    /// the value stack if it iterates something.
    LoopStart(NodeId),
    /// Run a loop's next iteration, or finish it if there are none.
    LoopNext(Box<Looping>),
    /// Take what a loop's `pull` gave off the value stack, and run the
    /// iteration it gives an item for, or finish the loop.
    LoopPulled(Box<Looping>),
    /// Take the value the show node `NodeId` shows, computed in full, and
    /// the function that gives a form under it, off the value stack, and
    /// give the form of each value in it with a form of its own.
    Show(NodeId),
    /// Take the forms of the values with their own forms off the value
    /// stack, and push the debug form of the value they are in.
    ShowRender(Box<Showing>),
    /// Take the key key node `NodeId` gives, computed in full, and the
    /// function that projects under it, off the value stack, and find the
    /// projections it needs.
    KeyBy(NodeId),
    /// Take the projections a key asked for off the value stack, and go on.
    KeyStep(Box<keys::KeyWalk>),
    /// Take a key computed in full off the value stack, find the
    /// projections it needs, as the keys of an object being made follow
    /// `Equatable`, and give it back.
    WalkKey(Box<(keys::KeysBy, Span)>),
    /// Take the list of pairs of gather node `NodeId`, and the function
    /// that projects if it has one, off the value stack, and make its
    /// object.
    Gather(NodeId),
    /// Take the next pair of an object being made of pairs.
    GatherNext(Box<keys::Gathering>),
    /// Take a pair, computed, off the value stack, and compute its key.
    GatherPair(Box<keys::Gathering>),
    /// Take a pair's key, computed in full, off the value stack, and add
    /// the pair.
    GatherKey(Box<keys::Gathering>),
    /// Take the iteration's exit off the value stack and go on as it says.
    LoopExit(Box<Looping>),
    /// Try the arms of match node `NodeId` on the value, from arm `usize`.
    MatchFrom(NodeId, usize, Value),
    /// Take the answer of the guard of arm `usize` of match node `NodeId`
    /// off the value stack: run the arm if it is `true`, or try the next.
    MatchGuard(NodeId, usize, Value),
    /// Take the object on the top of the value stack and push the value of
    /// the field that node `NodeId`, a `FieldNamed`, reads.
    GetFieldNamed(NodeId),
    /// Take the object on the top of the value stack and push its
    /// definition that node `NodeId`, a `Definition`, reads, bound to it.
    GetDefinition(NodeId),
    /// Take a key and the object under it off the value stack, and push
    /// the value of the object's field with that key that node `NodeId`, a
    /// `Lookup`, finds, or `none`.
    Lookup(NodeId),
    /// Take a type and a value off the value stack, and push whether the
    /// value is of the type.
    TestType {
        check_signatures: bool,
    },
    /// Go on with a test of a value's type, whose next value is on the top
    /// of the value stack, to be tested against the type.
    TestValue(Box<TypeTesting>, RtType),
    /// Take the value on the top of the value stack and push it converted,
    /// reporting a failure at the span.
    Convert(Arc<Coercion>, Span),
    /// Fail with this error.
    Fail(Box<EvalError>),
    /// Take the value on the top of the value stack and push it, bound to
    /// the object if it is a function in an object that is not bound.
    Bind(Lazy),
    /// Bind a field after computing it. Only functions need a receiver
    /// cell, even when the key and the field's type are unknown.
    BindField(Object),
    /// Take the value on the top of the value stack and push it, so that,
    /// if it is a function in an object, no read through an object binds
    /// it: see [`NodeKind::KeepOwn`].
    KeepOwn,
    /// Take the function on the top of the value stack and call it, as
    /// call node `NodeId` asks.
    Call(NodeId),
    /// A right subtree of the bundled iterable library's text join.
    Joined(joined::Joined),
    /// Call a thunk and keep the operands it actually evaluated.
    Explain(NodeId),
    /// Pack the thunk's result with its parts and call-only state.
    Explained(Box<explain::Report>),
    /// Return from a call, made at the span, to the code that made it.
    Return(Span),
}

/// A `try` that is running.
struct TryFrame {
    /// The run of its body, which code it runs runs in.
    activation: Arc<Activation>,
    /// Ordered steps to await before finishing. These belong to the
    /// frame, including when it moves into suspended work.
    steps: Option<Arc<crate::lazy::Steps>>,
    /// The `try` node.
    id: NodeId,
    /// How many values, environments and calls there were when it began,
    /// to go back to if it catches.
    values: usize,
    envs: usize,
    calls: usize,
    /// The values of the slots around it that its `catch` reads, as the
    /// `catch`'s body's outer captures list them.
    catch_outer: Box<[Lazy]>,
}

impl TryFrame {
    fn take_steps(&self) -> Vec<(Lazy, Option<Span>)> {
        self.steps
            .as_ref()
            .map(|steps| steps.take())
            .unwrap_or_default()
    }

    fn dependencies(&self, values: &mut Vec<Lazy>) {
        if let Some(steps) = &self.steps {
            steps.dependencies(values);
        }
    }
}

struct HostCall {
    function: Function,
    inputs: Vec<Option<Lazy>>,
    place: Span,
}

/// A value whose work was cut from a strand, with the code that needed it
/// and whether as a step, as its [`Task::Fill`] recorded them.
type Cut = (Lazy, Option<Span>, bool);

/// What waits for a step of ordered code set aside, before it finishes:
/// the `try` whose failures the step's are, the entry, or the run.
#[derive(Clone)]
enum Awaiter {
    Try(Arc<Activation>),
    Entry(Arc<crate::lazy::Steps>),
    Run,
}

/// A step set aside, the code that needed it, and what waits for it.
type Awaited = (Lazy, Option<Span>, Awaiter);

/// A failure that reached a `try` while it had steps set aside, which it
/// waits for first: see [`Task::Unwinding`].
struct Unwinding {
    frame: TryFrame,
    error: EvalError,
    /// Where the code that failed runs.
    context: Context,
}

/// The actual slot and line are kept so that cancellation can still
/// complete cleanup after a parallel branch's environments are released.
#[derive(Clone)]
struct Cleanup {
    value: Lazy,
    place: Span,
    line: Arc<Line>,
    /// Calls already issued by this cleanup when its branch parked.
    /// Cancellation must keep them visible until the cleanup resumes.
    waiting: Option<Arc<Vec<RawDemand>>>,
}

/// A loop being run.
struct Looping {
    /// The loop node.
    id: NodeId,
    /// The values of the slots around the loop that its body can read, as
    /// its body's outer captures list them.
    outer: Box<[Lazy]>,
    /// What is left to iterate.
    items: Items,
    /// The values of the carried bindings the next iteration is given.
    carried: Vec<Lazy>,
    /// Reused from one iteration to the next. Empty between iterations.
    slots: Vec<Lazy>,
    /// The values collected so far.
    collected: Vec<Lazy>,
    /// The value returned, if an iteration returned.
    returned: Option<Lazy>,
}

/// What a loop has left to iterate.
enum Items {
    /// Nothing, forever: a `while` loop, which only a `Stop` exit ends.
    Nothing,
    List {
        /// The next item: a position in the list, which reaches a rest
        /// only when the loop does.
        cursor: Cursor,
        positions: bool,
    },
    Range(crate::SteppedRange),
    String {
        text: Arc<str>,
        /// Where the next character starts, in bytes.
        offset: usize,
    },
    Object {
        object: Object,
        next: usize,
        /// The keys the loop takes.
        keys: Option<Arc<KeyFilter>>,
        /// If a value can be a function in the object, what binding it to
        /// the object is made in, and where: see [`Iterate::Object`].
        bind: Option<(Context, Span)>,
    },
    /// What is left of an iterator, or a stream, whose items are pulled by
    /// calling `pull` with it: see [`Iterate::Pull`].
    Pull {
        state: Lazy,
        pull: Function,
        /// Whether each item is given after its position.
        positions: bool,
        /// The position of the next item.
        next: usize,
        /// Whether it is a stream, whose `pull` gives only the item, and
        /// which stays as it is.
        stream: bool,
    },
}

impl Items {
    /// Begin the next iteration's slots with its item, returning false
    /// at the end. A lazy rest leaves the slots empty until it is ready.
    fn next(&mut self, program: &Program, slots: &mut Vec<Lazy>) -> Result<bool, Lazy> {
        debug_assert!(slots.is_empty());
        match self {
            Items::Nothing => {}
            Items::List { cursor, positions } => {
                let position = cursor.position();
                let item = match cursor.next() {
                    Next::Item(item) => item,
                    Next::End => return Ok(false),
                    Next::Need(rest) => return Err(rest),
                };
                if *positions {
                    let position = i64::try_from(position).expect("lists are shorter than 2 ** 63");
                    slots.push(Lazy::done(Value::from(position)));
                }
                slots.push(item);
            }
            Items::Range(range) => {
                let Some(value) = range.pop() else {
                    return Ok(false);
                };
                slots.push(Lazy::done(Value::Int(value)));
            }
            Items::String { text, offset } => {
                let Some(c) = text[*offset..].chars().next() else {
                    return Ok(false);
                };
                *offset += c.len_utf8();
                slots.push(Lazy::done(Value::String(c.to_string().into())));
            }
            Items::Object {
                object,
                next,
                keys,
                bind,
            } => loop {
                let Some(field) = object.fields().get(*next).cloned() else {
                    return Ok(false);
                };
                let key = &object.shape().fields()[*next].key;
                *next += 1;
                if keys.as_ref().is_none_or(|keys| finds(program, keys, key)) {
                    // A function in the object, bound to it, as a read
                    // gives it.
                    let field = match (bind, field.value()) {
                        (None, _) => field,
                        (Some(_), Some(Value::Function(function))) => {
                            let whole = Lazy::done(Value::Object(object.clone()));
                            function
                                .bind(&whole)
                                .map_or(field, |bound| Lazy::done(Value::Function(bound)))
                        }
                        (Some(_), Some(_)) => field,
                        (Some((context, span)), None) => Lazy::bind(
                            field,
                            Lazy::done(Value::Object(object.clone())),
                            *span,
                            context.clone(),
                        ),
                    };
                    slots.push(Lazy::done(key.to_value()));
                    slots.push(field);
                    break;
                }
            },
            Items::Pull { .. } => unreachable!("a pulled item is pulled by a call"),
        }
        Ok(true)
    }
}

/// The fields of the items of a list a block spreads, merged.
struct Merge {
    /// The item to add next.
    items: Cursor,
    fields: Gathered,
}

/// How many calls can be under way at once. A program that recurses
/// deeper fails, rather than using all the memory there is.
pub const MAX_CALL_DEPTH: usize = 100_000;

/// Work under way: what a [`Machine`] runs, as data that does not borrow
/// the program, so that it can be set aside and taken up again by another
/// run of the evaluator, on another thread.
///
/// A strand's work is divided at each [`Task::Fill`] into the work of
/// each value it is computing, which is what lets the work of a value
/// that waits be kept in the value: see
/// `docs/design/effects-and-requests.md`, "Waiting, and taking work up
/// again".
pub(crate) struct Strand {
    tasks: Vec<Task>,
    values: Vec<Value>,
    /// The slots the code being run can read, the current code's last.
    envs: Vec<Env>,
    /// How many calls are under way.
    calls: usize,
    /// Where the code being run runs: the `try` whose body made it, if
    /// any.
    context: Context,
    entry: Weak<crate::lazy::Steps>,
}

impl Strand {
    /// Adds the values and outstanding calls held by suspended work.
    pub(crate) fn dependencies(&self, values: &mut Vec<Lazy>, calls: &mut Vec<CallId>) {
        for env in &self.envs {
            values.extend(env.values.iter().cloned());
        }
        for value in &self.values {
            values.extend(value.parts());
        }
        for task in &self.tasks {
            match task {
                Task::Receive { call, pending, .. } => match pending.answer() {
                    None => calls.push(*call),
                    Some(Given::Handle(value, _)) => values.extend(value.upgrade()),
                    _ => {}
                },
                Task::Force(value)
                | Task::LoadCaptured(_, value, _)
                | Task::Resume(value, ..)
                | Task::Look(value, ..)
                | Task::CompleteLazy(value)
                | Task::Prepare(value, _) => values.push(value.clone()),
                Task::EndEntry(steps) => steps.dependencies(values),
                Task::Deferred(cleanup) | Task::Cleaning(cleanup, _) => {
                    values.push(cleanup.value.clone())
                }
                Task::Parallel(group) | Task::Branch(group) => group.dependencies(values),
                Task::TryEnd(frame) => frame.dependencies(values),
                Task::Unwinding(unwinding) => unwinding.frame.dependencies(values),
                Task::CallFromHost(args, ..) => {
                    values.extend(args.iter().map(|(arg, _)| arg.clone()))
                }
                Task::StartHostCall(call) => values.extend(call.inputs.iter().flatten().cloned()),
                _ => {}
            }
        }
    }

    /// Takes out the lazy values it holds that hold the rest of a chain:
    /// the value its top task needs next, if it is work cut from a strand
    /// that needs the value above it, the slots its code reads, and the
    /// parts of the values it has computed. So a chain of suspended
    /// values, each holding the next, as both the value its work needs and
    /// a slot its code reads, is dropped without recursing. See
    /// [`crate::lazy::dismantle`].
    pub(crate) fn take_next(&mut self) -> Vec<Lazy> {
        let mut taken = Vec::new();
        if let Some(Task::Resume(..)) = self.tasks.last() {
            let Some(Task::Resume(lazy, ..)) = self.tasks.pop() else {
                unreachable!("looked at above");
            };
            taken.push(lazy);
        }
        // A direct load holds its own capture. A pending completion
        // keeps the value being forced or a container that holds it.
        for task in self.tasks.drain(..) {
            if let Task::CompletePopped(lazy)
            | Task::MarkComplete(lazy)
            | Task::LoadCaptured(_, lazy, _) = task
            {
                taken.push(lazy);
            }
        }
        for env in &mut self.envs {
            env.values.take_inputs(&mut taken);
        }
        for value in std::mem::take(&mut self.values) {
            value.into_parts(&mut taken);
        }
        taken
    }

    /// Records that the `try`s it is running will never finish: a run
    /// dropped between its steps lets them go, so that they catch nothing
    /// more, as a `try` that has finished.
    pub(crate) fn abandon(&self) {
        for task in &self.tasks {
            match task {
                Task::TryEnd(frame) => frame.activation.finish(),
                Task::Unwinding(unwinding) => unwinding.frame.activation.finish(),
                _ => {}
            }
        }
    }

    /// A strand with nothing to do.
    fn empty() -> Self {
        Strand {
            tasks: Vec::new(),
            values: Vec::new(),
            envs: Vec::new(),
            calls: 0,
            context: None,
            entry: Weak::new(),
        }
    }

    /// A strand that computes the value of `graph`'s program in full.
    pub(crate) fn root(graph: &Graph) -> Self {
        let program = &**graph.program();
        Strand {
            tasks: vec![Task::Complete, Task::Eval(program.root())],
            values: Vec::new(),
            envs: vec![graph.root(program.entry())],
            calls: 0,
            context: None,
            entry: Weak::new(),
        }
    }

    /// A strand that computes `graph`'s `global` in full.
    #[cfg(test)]
    pub(crate) fn global(graph: &Graph, global: crate::ir::GlobalId) -> Self {
        Strand {
            tasks: vec![Task::Complete, Task::Force(graph.global(global))],
            values: Vec::new(),
            envs: Vec::new(),
            calls: 0,
            context: None,
            entry: Weak::new(),
        }
    }

    /// A strand that computes a value a host asked to look at: its own
    /// value, which for a list includes how many items it has.
    pub(crate) fn looking(needed: Needed) -> Self {
        let mut strand = Self::needing(needed);
        strand.tasks.insert(0, Task::Finish);
        strand
    }

    /// A strand that computes a value another strand certainly needs, as
    /// far as that strand needs it: see [`Needed`].
    pub(crate) fn needing(needed: Needed) -> Self {
        let force = Task::Resume(needed.lazy, needed.need, false);
        let tasks = match needed.prepare {
            Need::Complete => vec![Task::Complete, force],
            Need::Parts(parts) => vec![Task::PrepareParts(parts), force],
            Need::Look | Need::Lazy => vec![force],
        };
        Strand {
            tasks,
            calls: needed.calls,
            ..Strand::empty()
        }
    }
}

/// Why a run of the evaluator stopped.
pub(crate) enum Stopped {
    /// The strand finished, with its value or its failure.
    Finished(Result<Value, EvalError>),
    /// The strand must wait for what the first demand names: what is left
    /// of it, below the values it was computing, which hold their own work;
    /// the calls of the steps set aside that it waits for, in the demands
    /// after the first; and the values it will certainly need once it goes
    /// on, which other strands can compute meanwhile.
    Waiting(Strand, Vec<RawDemand>, Vec<Needed>),
}

/// A value a strand that stopped will certainly need when it goes on,
/// unless something before it fails: a part of a value it is computing in
/// full, or an argument a host needs computed before a call is issued. See
/// `docs/design/effects-and-requests.md`, "What a strand is".
#[derive(Clone)]
pub(crate) struct Needed {
    pub(crate) lazy: Lazy,
    /// Whether it is needed in full, or only its own value.
    pub(crate) prepare: Need,
    /// The code that needs it, if a trace would say.
    pub(crate) need: Option<Span>,
    /// How many calls are under way where it was found, so that a strand
    /// that computes it can call as deep as the strand that found it could.
    pub(crate) calls: usize,
    /// What needed it, as the steps of a trace would say.
    pub(crate) below: Below,
}

/// What needed the work of a strand, beyond its own tasks: for a strand
/// that computes a value another needs, the steps of a trace below the
/// value on that strand, innermost first, from `start` of `steps`.
#[derive(Clone, Default)]
pub(crate) struct Below {
    steps: Option<Arc<[TraceStep]>>,
    start: usize,
}

impl Below {
    fn steps(&self) -> impl Iterator<Item = TraceStep> + '_ {
        self.steps
            .iter()
            .flat_map(|steps| steps[self.start..].iter().copied())
    }
}

/// What a task says of where a strand is, as the strand's demands and the
/// values it will need are found: see [`marks`].
enum Mark {
    /// A step of a trace.
    Step(TraceStep),
    /// A value it will certainly need, in full or only its own value, and
    /// the code that needs it.
    Needed(Lazy, Need, Option<Span>),
    /// What waits for steps of ordered code set aside: see
    /// [`Machine::steps_waiting`].
    Awaits(Awaiter),
}

impl Mark {
    fn step(&self) -> Option<TraceStep> {
        match self {
            Mark::Step(step) => Some(*step),
            Mark::Needed(..) | Mark::Awaits(_) => None,
        }
    }
}

/// A task for a helper, borrowed so sizing the queue needs no extra
/// reference to the value. Completion can only remove such a need.
fn task_need(task: &Task) -> Option<(&Lazy, Need, Option<Span>)> {
    match task {
        Task::CompleteLazy(lazy) if !lazy.complete() => Some((lazy, Need::Complete, None)),
        Task::Look(lazy, need, _) => Some((lazy, Need::Look, *need)),
        Task::Prepare(lazy, parts) => Some((lazy, Need::Parts(parts), None)),
        _ => None,
    }
}

/// What `tasks` say of where the strand running them is, from the top:
/// what needed each value being computed, the value a piece of work cut
/// from a strand needs next, and each call under way, as steps of a trace;
/// and the values it will certainly need.
fn marks(tasks: &[Task]) -> impl DoubleEndedIterator<Item = Mark> + '_ {
    tasks.iter().rev().filter_map(|task| match task {
        Task::Fill {
            need: Some(span), ..
        }
        | Task::Resume(_, Some(span), _) => Some(Mark::Step(TraceStep::Value(*span))),
        Task::Return(span) => Some(Mark::Step(TraceStep::Call(*span))),
        Task::EndEntry(entry) => Some(Mark::Awaits(Awaiter::Entry(entry.clone()))),
        Task::TryEnd(frame) => Some(Mark::Awaits(Awaiter::Try(frame.activation.clone()))),
        Task::Unwinding(unwinding) => Some(Mark::Awaits(Awaiter::Try(
            unwinding.frame.activation.clone(),
        ))),
        _ => task_need(task).map(|(lazy, prepare, need)| Mark::Needed(lazy.clone(), prepare, need)),
    })
}

fn prepare(lazy: &Lazy, need: Need) -> Option<Task> {
    match need {
        Need::Lazy => None,
        // A computed list can still have an unknown end. Every other
        // computed value is ready for a host that only looks at it.
        Need::Look => match lazy.computed().map(Value::plain_ref) {
            None | Some(Value::List(_)) => Some(Task::Look(lazy.clone(), None, true)),
            Some(_) => None,
        },
        Need::Complete => Some(Task::CompleteLazy(lazy.clone())),
        Need::Parts(parts) => Some(Task::Prepare(lazy.clone(), parts)),
    }
}

/// What a stopped strand will need, next first. Its own call depth
/// includes the returns on `tasks`, but not calls in the suspended work
/// above them. Count those while sizing the queue for repeated waits.
fn needed(suspended: Vec<Mark>, tasks: &[Task], below: &Below, mut calls: usize) -> Vec<Needed> {
    let mut count = tasks
        .iter()
        .filter(|task| task_need(task).is_some())
        .count();
    for mark in &suspended {
        match mark {
            Mark::Step(TraceStep::Call(_) | TraceStep::DefinedCall { .. }) => calls += 1,
            Mark::Needed(..) => count += 1,
            _ => {}
        }
    }
    if count == 0 {
        return Vec::new();
    }
    let mut steps = Vec::new();
    let mut found = Vec::with_capacity(count);
    for mark in suspended.into_iter().chain(marks(tasks)) {
        match mark {
            Mark::Step(step) => {
                if matches!(step, TraceStep::Call(_) | TraceStep::DefinedCall { .. }) {
                    calls -= 1;
                }
                // Only steps below a need contribute to a helper's trace.
                if !found.is_empty() {
                    steps.push(step);
                }
            }
            Mark::Needed(lazy, prepare, need) => found.push(Needed {
                lazy,
                prepare,
                need,
                calls,
                // The following marks supply the rest of this trace.
                below: Below {
                    steps: None,
                    start: steps.len(),
                },
            }),
            Mark::Awaits(_) => {}
        }
    }
    if found.is_empty() {
        return Vec::new();
    }
    let shared = if steps.is_empty() {
        below.clone()
    } else {
        steps.extend(below.steps());
        Below {
            steps: Some(steps.into()),
            start: 0,
        }
    };
    for wanted in &mut found {
        wanted.below.steps = shared.steps.clone();
        wanted.below.start += shared.start;
    }
    found
}

/// Runs a [`Strand`] of a graph's program, which it borrows while it runs.
pub(crate) struct Machine<'p> {
    profile: Option<&'p mut EvaluationProfile>,
    graph: &'p Graph,
    program: &'p Program,
    /// Which run of the evaluator this is, as the values it computes
    /// record: see [`crate::graph`].
    run: RunId,
    tasks: Vec<Task>,
    values: Vec<Value>,
    text: text::Cache,
    /// Temporary space for setting up one call at a time. The function
    /// body and any explanation keep only the slots they read.
    call_slots: Vec<Lazy>,
    /// The slots the code being run can read, the current code's last.
    envs: Vec<Env>,
    /// How many calls are under way.
    calls: usize,
    /// Where the code being run runs: the `try` whose body made it, if
    /// any.
    context: Context,
    entry: Weak<crate::lazy::Steps>,
    /// The main line the ordered calls it issues are numbered on: the
    /// request's that runs it.
    line: Arc<Line>,
    /// What the strand must stop and wait for, once the task that found
    /// it has pushed the task that goes on when it is settled.
    stopping: Option<RawDemand>,
    /// Other branches waiting alongside the first one.
    siblings: Vec<RawDemand>,
    sibling_needs: Vec<Needed>,
    /// Whether what it must wait for is the pending result of an ordered
    /// call just issued, which it can run ahead of.
    ahead: bool,
    /// Whether the value whose computation begins next is forced as a step
    /// of a block: see [`Task::Step`].
    step: bool,
    /// Whether it waits for its line's steps set aside before it finishes:
    /// whether it runs the run's own strand.
    awaits_line: bool,
    /// Suspended values whose wait was found settled, the next to be taken
    /// up last: see [`Machine::follow`].
    ready: Vec<Lazy>,
    /// What the work set aside that the strand must wait for says of where
    /// it is, found while following it, from the top: see [`marks`].
    found: Vec<Mark>,
    /// What needed the strand's work, beyond its tasks.
    below: Below,
    /// Whether to cut the strand at every value being computed, and take
    /// the work up again, each time a value's computation begins: see
    /// [`cut`].
    #[cfg(feature = "cut-check")]
    cutting: bool,
    /// Whether a value's computation has begun since the strand was last
    /// cut.
    #[cfg(feature = "cut-check")]
    cut_due: bool,
    /// How many values' computations have begun since the strand was last
    /// cut.
    #[cfg(feature = "cut-check")]
    begun_since_cut: usize,
    /// How many cuts of more than one piece it has made, for choosing
    /// which to hand to another strand.
    #[cfg(feature = "cut-check")]
    handed: usize,
    /// Whether it hands pieces to another strand, and computes what it will
    /// need on strands of their own: not if it is such a strand.
    #[cfg(feature = "cut-check")]
    hands: bool,
    /// How many cuts it has made, for choosing at which to compute what it
    /// will need on strands of their own.
    #[cfg(feature = "cut-check")]
    helping: usize,
    /// When handing an interior piece to a helper, the branch or cleanup
    /// owning its ordered calls may be below the cut.
    #[cfg(feature = "cut-check")]
    inherited_line: Option<Arc<Line>>,
}

impl<'p> Machine<'p> {
    pub(crate) fn profiling(mut self, profile: Option<&'p mut EvaluationProfile>) -> Self {
        self.profile = profile;
        self
    }

    #[cold]
    fn observe(&mut self, place: Span, event: EvaluationEvent, need: Option<Span>) {
        let Some(profile) = self.profile.as_deref_mut() else {
            return;
        };
        profile.record(place, event, || {
            let cause = need
                .map(TraceStep::Value)
                .into_iter()
                .chain(steps(&self.tasks))
                .chain(self.below.steps());
            chain_of(place, cause.take(32))
        });
    }

    /// A machine that computes the value of `graph`'s program in full,
    /// cutting its strand as `cut` says if `cutting` is set and the
    /// check is built.
    pub(crate) fn new(graph: &'p Graph, cutting: bool) -> Self {
        Self::resume(graph, Strand::root(graph), Line::new(), cutting)
    }

    /// A machine that runs `strand`, reading `graph`'s values, and numbers
    /// the ordered calls it issues on `line`.
    pub(crate) fn resume(graph: &'p Graph, strand: Strand, line: Arc<Line>, cutting: bool) -> Self {
        let Strand {
            tasks,
            values,
            envs,
            calls,
            context,
            entry,
        } = strand;
        #[cfg(not(feature = "cut-check"))]
        let _ = cutting;
        Self {
            graph,
            program: graph.program(),
            profile: None,
            run: graph.start_run(),
            tasks,
            values,
            envs,
            calls,
            context,
            entry,
            line,
            text: text::Cache::default(),
            call_slots: Vec::new(),
            stopping: None,
            siblings: Vec::new(),
            sibling_needs: Vec::new(),
            ahead: false,
            step: false,
            awaits_line: true,
            ready: Vec::new(),
            found: Vec::new(),
            below: Below::default(),
            #[cfg(feature = "cut-check")]
            cutting,
            #[cfg(feature = "cut-check")]
            cut_due: false,
            #[cfg(feature = "cut-check")]
            begun_since_cut: 0,
            #[cfg(feature = "cut-check")]
            handed: 0,
            #[cfg(feature = "cut-check")]
            hands: true,
            #[cfg(feature = "cut-check")]
            helping: 0,
            #[cfg(feature = "cut-check")]
            inherited_line: None,
        }
    }

    /// A machine that computes `needed`, a value a strand of a run that
    /// stopped will need, as far as it needs it, on a strand of its own,
    /// numbering the ordered calls it issues on `line`, the run's.
    pub(crate) fn needing(graph: &'p Graph, needed: Needed, line: Arc<Line>) -> Self {
        let below = needed.below.clone();
        let mut machine = Self::resume(graph, Strand::needing(needed), line, false);
        machine.below = below;
        // The line's steps are the run's own strand's to wait for.
        machine.awaits_line = false;
        machine
    }

    /// Computes `graph`'s `global` in full.
    #[cfg(test)]
    pub(crate) fn global(graph: &'p Graph, global: crate::ir::GlobalId) -> Self {
        Self::resume(graph, Strand::global(graph, global), Line::new(), false)
    }

    /// Records that a value this run computed is filled or failed, and
    /// wakes the runs that wait, if one waits for it.
    fn finished(&self, waited: bool) {
        if waited {
            self.graph.wake();
        }
    }

    /// Runs the strand until it finishes.
    ///
    /// # Panics
    ///
    /// If it waits for a host's result, which only a [`crate::Run`] can.
    pub(crate) fn run(self) -> Result<Value, EvalError> {
        match self.run_until_stopped() {
            Stopped::Finished(outcome) => outcome,
            Stopped::Waiting(..) => {
                panic!("an evaluation waited for a host's result: only a `Run` can wait")
            }
        }
    }

    /// Runs the strand until it finishes or must wait. A strand that waits
    /// is cut at every value it is computing, and what is left of it is
    /// given back, to be run again once what it waits for is settled.
    pub(crate) fn run_until_stopped(mut self) -> Stopped {
        loop {
            if let Some(demand) = self.stopping.take() {
                if std::mem::take(&mut self.ahead)
                    && self.scoped_line(&self.tasks).is_none()
                    && let Some(at) = self.step_waiting()
                {
                    self.run_ahead(at);
                    continue;
                }
                // A call that an earlier one's failure overtook is never
                // answered by a host that keeps the order: the step that
                // failed is computed instead, and fails where it is waited
                // for. Its own top task waits for the call again if not.
                if let Some((step, need, awaiter)) = self.overtaken(&demand) {
                    let values = self.values.len();
                    self.tasks.push(Task::Overtaking { awaiter, values });
                    self.tasks.push(Task::Look(step, need, false));
                    continue;
                }
                // Found before cutting, which puts the tasks of each value's
                // work in the value; and so are the calls of the steps set
                // aside that the strand waits for, so that a host's answer
                // to one, which may be a failure, wakes the run.
                if let Some(at) = self.suspended_branch() {
                    self.park_branch(at, demand);
                    continue;
                }
                let mut demands = vec![demand];
                let mut unique = Demands::new(&mut demands);
                for sibling in self.siblings.drain(..) {
                    unique.add(sibling.call, || sibling);
                }
                self.steps_waiting(&mut demands);
                let mut found = self.needed();
                found.append(&mut self.sibling_needs);
                self.cut();
                let strand = Strand {
                    tasks: std::mem::take(&mut self.tasks),
                    values: std::mem::take(&mut self.values),
                    envs: std::mem::take(&mut self.envs),
                    calls: self.calls,
                    context: self.context.take(),
                    entry: std::mem::take(&mut self.entry),
                };
                return Stopped::Waiting(strand, demands, found);
            }
            #[cfg(feature = "cut-check")]
            if std::mem::take(&mut self.cut_due) && self.cutting {
                self.cut_and_rejoin();
            }
            let Some(task) = self.tasks.pop() else {
                // The run's value is given once its line's steps set aside
                // have finished.
                if self.awaits_line {
                    let steps = self.line.steps().take();
                    if !steps.is_empty() {
                        self.await_steps(steps);
                        continue;
                    }
                }
                break;
            };
            let failed = match task {
                Task::Rethrow(error, context) => Err((Arc::unwrap_or_clone(error), context)),
                task => self.step(task).map_err(|error| {
                    let context = self.context.clone();
                    (error, context)
                }),
            };
            if let Err((error, context)) = failed
                && let Err(error) = self.unwind(error, &context)
            {
                return Stopped::Finished(Err(error));
            }
        }
        debug_assert_eq!(self.values.len(), 1, "a program computes one value");
        Stopped::Finished(Ok(self.values.pop().expect("a program computes a value")))
    }

    /// Unwinds the task stack after `error`, raised by code running in
    /// `context`, to the `try` that catches it, and goes on there. Each
    /// value whose computation it abandons fails with it. Returns the
    /// error, with its trace, if nothing catches it.
    fn unwind(&mut self, mut error: EvalError, context: &Context) -> Result<(), EvalError> {
        if error.error.is_none()
            && let Some(family) = self.program.error_family()
        {
            error.error = error.kind.to_value(family).map(Box::new);
        }
        // An abort, or a failure where there is no `Error` to catch, goes
        // past every `try`.
        let target = if error.error.is_some() && !error.is_abort() {
            catcher(context).cloned()
        } else {
            None
        };
        while let Some(task) = self.tasks.pop() {
            match task {
                // A value of a cycle fails as itself, and its failure goes
                // on from it: see [`Machine::cycle`].
                Task::Fill { lazy, need, .. } => {
                    // A value the library made in a call from the author's
                    // code, needed outside it, failed in that call.
                    let made = match self.tasks.last() {
                        Some(Task::Restore(needing)) => entered_outside(lazy.context(), needing),
                        _ => None,
                    };
                    let waited = lazy.fail(&mut error, &target, |error| {
                        if let Some(call) = made {
                            record(error, call);
                        }
                        if let Some(span) = need {
                            record(error, TraceStep::Value(span));
                        }
                    });
                    self.finished(waited);
                }
                Task::Leave => {
                    self.envs.pop();
                }
                Task::Return(span) => {
                    let definition = self
                        .envs
                        .pop()
                        .and_then(|env| self.program.body((env.fragment, env.body)).definition());
                    self.calls -= 1;
                    let step = definition.map_or(TraceStep::Call(span), |definition| {
                        TraceStep::DefinedCall {
                            place: span,
                            definition,
                        }
                    });
                    record(&mut error, step);
                }
                Task::Restore(context) => self.context = context,
                Task::RestoreEntry(entry) => self.entry = entry,
                Task::Deferred(cleanup) => {
                    self.clean(cleanup, Some((Arc::new(error), context.clone())));
                    return Ok(());
                }
                Task::Cleaning(_, Some((original, from))) => {
                    if error.is_abort() && !original.is_abort() {
                        error.also((*original).clone());
                    } else {
                        let mut primary = Arc::unwrap_or_clone(original);
                        primary.also(error);
                        self.tasks.push(Task::Rethrow(Arc::new(primary), from));
                        return Ok(());
                    }
                }
                Task::Branch(group) => self.cancel_siblings(*group),
                Task::ResumeData(plan) if !error.is_abort() => {
                    error = plan.failure(self.program, error);
                }
                // A step whose call failed, computed before a call that
                // failure overtook, failed: the work above what waits for
                // the step is given up, and the failure goes on from there,
                // as if the strand had waited for the step in order.
                // Otherwise the strand waits for the call, as it was about
                // to.
                Task::Overtaking { awaiter, values } => match self.awaiter_at(&awaiter) {
                    Some(at) => self.give_up(at, &error, &target),
                    None => {
                        self.values.truncate(values);
                        return Ok(());
                    }
                },
                // The handle given as the call's result failed, and so did
                // the call: it overtook the calls issued after it.
                Task::Received(line, number) => {
                    if let Some(line) = line.upgrade() {
                        line.received(number, true);
                    }
                }
                Task::EndEntry(entry) => {
                    if !error.is_abort()
                        && let steps = entry.take()
                        && !steps.is_empty()
                    {
                        self.tasks.push(Task::EndEntry(entry));
                        self.tasks
                            .push(Task::Rethrow(Arc::new(error), context.clone()));
                        self.await_steps(steps);
                        return Ok(());
                    }
                    self.entry = Weak::new();
                }
                // A step set aside that a `try` waited for failed: the
                // failure the `try` was reached by first is let go, since
                // the step's came before it.
                Task::TryEnd(_) | Task::Unwinding(_) => {
                    let frame = match task {
                        Task::TryEnd(frame) => *frame,
                        Task::Unwinding(unwinding) => unwinding.frame,
                        _ => unreachable!("matched above"),
                    };
                    // Its steps set aside came before the failure, so one
                    // of them failing is the failure it catches: it waits
                    // for them first. An abort waits for nothing.
                    if !error.is_abort() {
                        let steps = frame.take_steps();
                        if !steps.is_empty() {
                            let context = context.clone();
                            let unwinding = Unwinding {
                                frame,
                                error,
                                context,
                            };
                            self.tasks.push(Task::Unwinding(Box::new(unwinding)));
                            self.await_steps(steps);
                            return Ok(());
                        }
                    }
                    frame.activation.finish();
                    if target
                        .as_ref()
                        .is_some_and(|target| Arc::ptr_eq(target, &frame.activation))
                    {
                        self.catch(frame, error);
                        return Ok(());
                    }
                }
                _ => {}
            }
        }
        // So does a run's failure, its line's steps set aside.
        if self.awaits_line && !error.is_abort() {
            let steps = self.line.steps().take();
            if !steps.is_empty() {
                let context = context.clone();
                self.tasks.push(Task::Rethrow(Arc::new(error), context));
                self.await_steps(steps);
                return Ok(());
            }
        }
        Err(error)
    }

    /// What the strand, about to stop, will certainly need when it goes on:
    /// see [`Needed`]. Found before it is cut, which puts the tasks of each
    /// value's work in the value; with what was found in the work set aside
    /// that it waits for, above its own tasks.
    fn needed(&mut self) -> Vec<Needed> {
        needed(
            std::mem::take(&mut self.found),
            &self.tasks,
            &self.below,
            self.calls,
        )
    }

    /// Arranges for each of `steps`, steps of ordered code set aside, to be
    /// computed, the first first, before the tasks below.
    fn await_steps(&mut self, steps: Vec<(Lazy, Option<Span>)>) {
        self.tasks.extend(
            steps
                .into_iter()
                .rev()
                .map(|(step, need)| Task::Look(step, need, false)),
        );
    }

    /// Finishes the `try` of `frame`, whose task has been taken, once it has
    /// no steps set aside to wait for; otherwise waits for those first.
    fn end_try(&mut self, frame: Box<TryFrame>) {
        let steps = frame.take_steps();
        if steps.is_empty() {
            frame.activation.finish();
            self.context = frame.activation.parent().clone();
        } else {
            self.tasks.push(Task::TryEnd(frame));
            self.await_steps(steps);
        }
    }

    /// Catches `error` in the `try` of `frame`, whose task has been taken:
    /// goes on with its `catch`, or gives the error.
    fn catch(&mut self, frame: TryFrame, error: EvalError) {
        let program = self.program;
        self.values.truncate(frame.values);
        debug_assert_eq!(self.envs.len(), frame.envs, "unwinding left its runs");
        self.envs.truncate(frame.envs);
        self.calls = frame.calls;
        self.context = frame.activation.parent().clone();
        // The value caught remembers the failure, so that throwing it
        // again keeps its trace.
        let caught = match error.error.as_deref().cloned() {
            Some(Value::Marked(marked)) => Value::Marked(Arc::new(crate::value::Marked::new(
                marked.mark.clone(),
                marked.value.clone(),
                Some(Arc::new(error)),
            ))),
            Some(other) => other,
            None => unreachable!("only an error with a value is caught"),
        };
        // The runs left are those around the `try`, which it is a node of.
        let (fragment, code) = (self.env().fragment, self.code());
        let NodeKind::Try(node) = &code.node(frame.id).kind else {
            unreachable!("only a `try` catches");
        };
        match node.catch {
            Some(catch) => {
                let (_, env) = run(
                    program,
                    fragment,
                    catch,
                    vec![Some(Lazy::done(caught))],
                    &frame.catch_outer,
                    &self.context,
                );
                self.tasks.push(Task::Leave);
                self.tasks.push(Task::Eval(
                    code.body(catch)
                        .entry_node()
                        .expect("a `catch` has an entry"),
                ));
                self.envs.push(env);
            }
            None => self.values.push(caught),
        }
    }

    /// Runs one task.
    fn step(&mut self, task: Task) -> Result<(), EvalError> {
        match task {
            Task::Eval(id) => self.eval(id),
            Task::Parallel(group) => self.advance_group(group),
            Task::Branch(group) => {
                self.pop();
                self.tasks.push(Task::Parallel(group));
            }
            Task::Deferred(cleanup) => self.clean(cleanup, None),
            Task::Cleaning(_, failure) => {
                self.pop();
                if let Some((error, context)) = failure {
                    self.tasks.push(Task::Rethrow(error, context));
                }
            }
            Task::DecodeData(span) => self.decode_data(span)?,
            Task::ConstructData(span) => self.construct_data(span)?,
            Task::ResumeData(plan) => self.resume_data(*plan),
            Task::Apply(id) if self.apply_waits(id) => {}
            Task::Apply(id) | Task::ApplyReached(id) => {
                let value = self.apply(id)?;
                self.values.push(value);
            }
            Task::Choose(id) => self.choose(id),
            Task::ChainStep(id, index) => self.chain_step(id, index),
            Task::GetField(index) => {
                let Value::Object(object) = self.pop().plain() else {
                    unreachable!("the checker guarantees an object");
                };
                self.force(&object.fields()[index as usize]);
            }
            Task::GetItem(id) => self.get_item(id)?,
            Task::GetFieldNamed(id) => {
                let NodeKind::FieldNamed {
                    name, hint, bind, ..
                } = &self.code().node(id).kind
                else {
                    unreachable!("only `FieldNamed` reads a field by name");
                };
                let Value::Object(object) = self.pop().plain() else {
                    unreachable!("the checker guarantees an object");
                };
                let index =
                    field_index(&object, name, *hint).expect("the checker guarantees the field");
                self.read_field(object, index, *bind, self.code().node(id).span);
            }
            Task::GetDefinition(id) => {
                let NodeKind::Definition { key, .. } = &self.code().node(id).kind else {
                    unreachable!("only `Definition` reads a definition");
                };
                let Value::Object(object) = self.pop().plain() else {
                    unreachable!("the checker guarantees an object");
                };
                let lazy = object
                    .definition(key)
                    .expect("the checker guarantees the definition")
                    .clone();
                self.tasks.push(Task::BindField(object));
                self.force_at(&lazy, Some(self.code().node(id).span));
            }
            Task::TestType { check_signatures } => {
                let Value::Type(ty) = self.pop() else {
                    unreachable!("the checker guarantees a type");
                };
                let value = self.pop();
                self.test_type(Box::new(TypeTesting::new(
                    self.program,
                    value,
                    (*ty).clone(),
                    check_signatures,
                )));
            }
            Task::TestValue(mut testing, ty) => {
                let value = self.pop();
                testing.step(self.program, value, ty);
                self.test_type(testing);
            }
            Task::Lookup(id) => {
                let node = self.code().node(id);
                let NodeKind::Lookup {
                    filter, optional, ..
                } = &node.kind
                else {
                    unreachable!("only `Lookup` looks up a key");
                };
                let key = Key::from_value(self.pop());
                let Value::Object(object) = self.pop().plain() else {
                    unreachable!("the checker guarantees an object");
                };
                match object.shape().position(&key) {
                    Some(at) if finds(self.program, filter, &key) => {
                        self.read_field(object, at, true, node.span);
                    }
                    _ if *optional => self.values.push(Value::None),
                    _ => {
                        let kind = ErrorKind::KeyNotFound { key: key.written() };
                        return Err(EvalError::new(kind, node.span));
                    }
                }
            }
            Task::Bind(object) => self.bind_receiver(|| object),
            Task::BindField(object) => self.bind_receiver(|| Lazy::done(Value::Object(object))),
            Task::KeepOwn => {
                let value = match self.pop() {
                    Value::Function(function) => Value::Function(function.kept_own()),
                    value => value,
                };
                self.values.push(value);
            }
            Task::MatchFrom(id, from, value) => self.match_from(id, from, value),
            Task::Fail(error) => return Err(*error),
            Task::Call(id) => self.call(id)?,
            Task::Joined(work) => self.join_parts(work)?,
            Task::Explain(id) => self.explain(id)?,
            Task::Explained(report) => {
                let result = self.pop();
                self.values.push(report.finish(result));
            }
            Task::Return(_) => {
                self.envs.pop();
                self.calls -= 1;
            }
            Task::Convert(coercion, span) => {
                // A list converted to a tuple, or to a union that has one,
                // has its length found first, which chooses the tuple.
                if let Some(value) = self.values.last()
                    && let Value::List(list) = value.plain_ref()
                    && list.len().is_none()
                    && lists::converts_to_tuple(self.program, &coercion, value)
                {
                    let cursor = Cursor::new(list);
                    self.tasks.push(Task::Convert(coercion, span));
                    self.tasks.push(Task::Reach(cursor, usize::MAX));
                    return Ok(());
                }
                let value = self.pop();
                let value = convert(self.program, &coercion, value, span, &self.context)?;
                self.values.push(value);
            }
            Task::MatchGuard(id, arm, value) => {
                if boolean(self.pop()) {
                    let NodeKind::Match { arms, .. } = &self.code().node(id).kind else {
                        unreachable!("only a match has guards");
                    };
                    self.tasks.push(Task::Eval(arms[arm]));
                } else {
                    self.tasks.push(Task::MatchFrom(id, arm + 1, value));
                }
            }
            Task::Equality(id) => self.start_equality(id),
            Task::Equal(equal) => self.next_pair(equal),
            Task::EqualStep(equal) => self.equal_step(equal),
            Task::Contains(id) => self.start_contains(id),
            Task::SpreadItems => {
                let merge = match self.pop().plain() {
                    object @ Value::Object(_) => {
                        self.values.push(object);
                        return Ok(());
                    }
                    Value::List(items) => Merge {
                        items: Cursor::new(&items),
                        fields: Gathered::default(),
                    },
                    Value::None => Merge {
                        items: Cursor::new(&List::new(Vec::new())),
                        fields: Gathered::default(),
                    },
                    _ => unreachable!("the checker guarantees an object, a list of them, or none"),
                };
                self.tasks.push(Task::SpreadNext(Box::new(merge)));
            }
            Task::SpreadNext(mut merge) => match merge.items.next() {
                Next::Item(item) => {
                    self.tasks.push(Task::SpreadStep(merge));
                    self.force_later(item);
                }
                Next::End => self.values.push(Value::Object(merge.fields.finish())),
                Next::Need(rest) => {
                    self.tasks.push(Task::SpreadNext(merge));
                    self.tasks.push(Task::Discard);
                    self.force(&rest);
                }
            },
            Task::SpreadStep(mut merge) => {
                let Value::Object(item) = self.pop().plain() else {
                    unreachable!("the checker guarantees a list of objects");
                };
                for (name, value) in item.shape().fields().iter().zip(item.fields()) {
                    merge.fields.put(name.clone(), value.clone());
                }
                self.tasks.push(Task::SpreadNext(merge));
            }
            Task::ContainsNext(contains) => self.contains_next(contains),
            Task::LoopStart(id) => self.loop_start(id)?,
            Task::LoopNext(looping) => self.loop_next(looping),
            Task::LoopPulled(looping) => self.loop_pulled(looping),
            Task::Show(id) => self.show(id),
            Task::KeyBy(id) => self.key_by(id),
            Task::KeyStep(walk) => self.key_step(walk),
            Task::WalkKey(walking) => {
                let (by, span) = *walking;
                let value = self.pop();
                self.walk_key_from(value, by, span);
            }
            Task::Gather(id) => self.gather(id),
            Task::GatherNext(gathering) => self.gather_next(gathering),
            Task::GatherPair(gathering) => self.gather_pair(gathering),
            Task::GatherKey(gathering) => self.gather_key(gathering)?,
            Task::ShowRender(showing) => self.render(&showing),
            Task::LoopExit(looping) => {
                let index = int(self.pop())
                    .to_i64()
                    .and_then(|index| usize::try_from(index).ok())
                    .expect("the checker gives exits small indexes");
                self.loop_exit(looping, index);
            }
            Task::ContainsCheck(contains) => {
                if boolean(self.pop()) {
                    self.values.push(Value::Bool(!contains.negate));
                } else {
                    self.tasks.push(Task::ContainsNext(contains));
                }
            }
            Task::Force(lazy) => self.force(&lazy),
            Task::LoadCaptured(slot, lazy, span) => self.load(slot, lazy, span),
            Task::Fold(plan) => {
                let initial = self.pop();
                self.values
                    .push(plan.run(self.program.fragment(plan.fragment), initial)?);
            }
            Task::EndEntry(entry) => {
                let steps = entry.take();
                if steps.is_empty() {
                    self.entry = Weak::new();
                } else {
                    self.tasks.push(Task::EndEntry(entry));
                    self.await_steps(steps);
                }
            }
            Task::RestoreEntry(entry) => self.entry = entry,
            // The step it is below did not fail.
            Task::Overtaking { .. } => {}
            Task::TestHandleAnswer(op, place, checked) => {
                let value = self.pop();
                self.test_answer(op, place, Given::Value(value), checked)?;
            }
            Task::Received(line, number) => {
                if let Some(line) = line.upgrade() {
                    line.received(number, false);
                }
            }
            Task::CallFromHost(args, instance, place) => {
                self.call_from_host(args, instance, place)?
            }
            Task::StartHostCall(call) => self.start_host_call(*call)?,
            Task::Discard => {
                self.pop();
            }
            Task::Issue(id, place) => self.issue(id, place),
            Task::Answered {
                op,
                place,
                error,
                failure,
            } => self.answered(op, place, error, failure)?,
            Task::Receive {
                op,
                place,
                call,
                pending,
                order,
            } => self.receive(op, place, call, pending, order)?,
            Task::Resume(lazy, need, step) => self.force_as(&lazy, need, step),
            Task::Step(id) => {
                let node = self.code().node(id);
                match node.kind {
                    NodeKind::Load(slot) => {
                        let lazy = self.env().slot(self.program, slot).clone();
                        self.force_as(&lazy, Some(node.span), true);
                    }
                    _ => self.eval(id),
                }
            }
            Task::Unwinding(unwinding) => {
                // Its steps finished: the failure goes on from the `try`.
                let Unwinding {
                    frame,
                    error,
                    context,
                } = *unwinding;
                self.tasks.push(Task::TryEnd(Box::new(frame)));
                self.tasks.push(Task::Rethrow(Arc::new(error), context));
            }
            Task::Fill {
                lazy, values, envs, ..
            } => {
                debug_assert_eq!(
                    self.values.len(),
                    values as usize + 1,
                    "a value's work leaves its value on the values it found"
                );
                debug_assert_eq!(
                    self.envs.len(),
                    envs as usize,
                    "a value's work leaves the environments it found"
                );
                self.text.release_private();
                let value = self.values.last().expect("a value was computed");
                let (waited, deep) = lazy.fill(value.clone());
                self.finished(waited);
                if deep {
                    self.graph.identities.collapse(&lazy);
                }
            }
            Task::Leave => {
                self.envs.pop();
            }
            Task::Complete => {
                let value = self.values.last().expect("a value was computed");
                Self::complete_parts(self.graph, &mut self.tasks, value, None);
            }
            Task::CompleteLazy(lazy) => {
                if lazy.complete() {
                    return Ok(());
                }
                if let Some(value) = lazy.computed() {
                    Self::complete_parts(self.graph, &mut self.tasks, value, Some(&lazy));
                } else {
                    self.tasks.push(Task::CompletePopped(lazy.clone()));
                    self.force(&lazy);
                }
            }
            Task::MarkComplete(lazy) => lazy.mark_complete(),
            Task::Prepare(lazy, parts) => {
                self.tasks.push(Task::Discard);
                self.tasks.push(Task::PrepareParts(parts));
                self.force(&lazy);
            }
            Task::PrepareParts(need) => {
                let value = self.values.last().expect("the container was computed");
                if self.graph.identities.prepared(value, Need::Parts(need)) {
                    return Ok(());
                }
                // A list's rest is the same container, continued, so it is
                // prepared as the list is.
                let value = value.plain_ref();
                if let Value::List(list) = value
                    && let Some(rest) = list.rest()
                {
                    self.tasks.push(Task::Prepare(rest.clone(), need));
                }
                // Lazy parts need neither a walk nor a flat copy of a join.
                if !matches!(need, Need::Lazy) {
                    let parts = match value {
                        Value::List(list) => list.known(),
                        Value::Object(object) => object.fields(),
                        _ => return Ok(()),
                    };
                    self.tasks
                        .extend(parts.iter().rev().filter_map(|part| prepare(part, *need)));
                }
            }
            Task::Look(lazy, need, finish) => {
                self.tasks.push(Task::Discard);
                if finish {
                    self.tasks.push(Task::Finish);
                }
                self.force_at(&lazy, need);
            }
            Task::Finish => {
                let value = self.values.last().expect("a value was computed");
                if let Value::List(list) = value.plain_ref()
                    && list.len().is_none()
                {
                    let cursor = Cursor::new(list);
                    self.tasks.push(Task::Reach(cursor, usize::MAX));
                }
            }
            Task::Reach(mut cursor, target) => {
                if let Err(rest) = cursor.reach(target) {
                    self.tasks.push(Task::Reach(cursor, target));
                    self.tasks.push(Task::Discard);
                    self.force(&rest);
                }
            }
            Task::Rest(step, span) => self.rest_step(step, span),
            Task::Pulled(pull, span) => self.pulled(pull, span),
            Task::Filter(cursor, test, waiting, span) => {
                self.filter_step(cursor, test, waiting, span)
            }
            Task::Window(cursor, skip, take, span) => self.window_step(cursor, skip, take, span),
            Task::Chunks(work) => self.chunks_step(work),
            Task::EqualLengths(work) => self.equal_lengths(work),
            Task::CompletePopped(lazy) => {
                let value = self.pop();
                Self::complete_parts(self.graph, &mut self.tasks, &value, Some(&lazy));
            }
            Task::Restore(context) => self.context = context,
            Task::TryEnd(frame) => self.end_try(frame),
            Task::Settle(activation) => {
                let value = self.values.last().expect("a value was computed");
                self.tasks
                    .push(Task::SettleValue(activation, value.clone()));
            }
            Task::SettleValue(activation, value) => {
                // A list's rest is a part, settled after its known items:
                // a `try` that made a list whose length can fail finds its
                // length before it chooses a side.
                let (parts, rest) = match value.plain_ref() {
                    Value::Object(object) => (object.fields(), None),
                    Value::List(list) => (list.known(), list.rest()),
                    _ => (&[][..], None),
                };
                self.tasks
                    .extend(rest.map(|lazy| Task::SettleLazy(activation.clone(), lazy.clone())));
                self.tasks.extend(
                    parts
                        .iter()
                        .rev()
                        .map(|lazy| Task::SettleLazy(activation.clone(), lazy.clone())),
                );
            }
            Task::SettleLazy(activation, lazy) => self.settle_lazy(activation, &lazy),
            Task::SettlePopped(activation) => {
                let value = self.pop();
                self.tasks.push(Task::SettleValue(activation, value));
            }
            Task::Rethrow(..) => unreachable!("handled by `run`"),
        }
        Ok(())
    }

    /// Complete each part in order, including a list's rest after its
    /// known items. Only a successful traversal reaches the last task.
    /// An error unwinds past it, and a suspension keeps it pending.
    fn complete_parts(graph: &Graph, tasks: &mut Vec<Task>, value: &Value, owner: Option<&Lazy>) {
        let (parts, rest) = match value.plain_ref() {
            Value::Object(object) => (object.fields(), None),
            Value::List(list) => (list.known(), list.rest()),
            _ => return,
        };
        if graph.identities.prepared(value, Need::Complete) {
            return;
        }
        if let Some(owner) = owner {
            tasks.push(Task::MarkComplete(owner.clone()));
        }
        tasks.extend(rest.cloned().map(Task::CompleteLazy));
        tasks.extend(parts.iter().rev().cloned().map(Task::CompleteLazy));
    }

    /// Settles `lazy`, a part of the result of the `try` running in
    /// `activation`: computes it, if the `try` made it and it can fail,
    /// then settles its value. A value made elsewhere, or that cannot
    /// fail, is left as it is.
    fn settle_lazy(&mut self, activation: Arc<Activation>, lazy: &Lazy) {
        let context = lazy.context();
        // A value computed where no code made it, such as a list a loop
        // collected, holds what the code around it made.
        let made_here = within(context, &activation);
        if let Some(value) = lazy.value() {
            if made_here || context.is_none() {
                self.tasks.push(Task::SettleValue(activation, value));
            }
            return;
        }
        if made_here && lazy.may_fail() {
            self.tasks.push(Task::SettlePopped(activation));
            self.force(lazy);
        }
    }

    /// The slots the current code can read.
    fn env(&self) -> &Env {
        self.envs.last().expect("code is running")
    }

    /// The fragment of the code running: a node is always evaluated in a
    /// run of its own body, and the tasks of a node run while that run's
    /// slots are the current code's.
    fn code(&self) -> &'p Fragment {
        self.program.fragment(self.env().fragment)
    }

    /// Arranges for a lazy value to be pushed once the tasks pushed after
    /// this have run.
    fn force_later(&mut self, lazy: Lazy) {
        self.tasks.push(Task::Force(lazy));
    }

    /// Calls the function on the top of the value stack, as call node `id`
    /// asks: starts a run of its body with the arguments, and evaluates
    /// its result.
    fn call(&mut self, id: NodeId) -> Result<(), EvalError> {
        let program = self.program;
        let code = self.code();
        let node = code.node(id);
        let Value::Function(function) = self.pop().plain() else {
            unreachable!("the checker guarantees a function");
        };
        let env = self.env();
        let (args, state) = match &node.kind {
            NodeKind::Call { args, .. } => (args, None),
            NodeKind::CallInPlace { args, state, .. } => {
                (args, Some(env.slot(program, *state).clone()))
            }
            _ => unreachable!("only a call calls"),
        };
        let body = program.body(function.body());
        if body.joined
            && state.is_none()
            && function.body() == (env.fragment, env.body)
            && let Some(work) = self.joined_right(body, args, id)
        {
            return self.start_joined(work);
        }
        let mut inputs = call_inputs(
            program,
            &function,
            args.iter()
                .map(|arg| arg.map(|slot| env.slot(program, slot).clone())),
        );
        match state {
            // A lambda that changes its caller's bindings takes their
            // values, and gives its result with their new values.
            Some(state) if body.is_stateful() => inputs.push_state(state),
            // Any other callable changes nothing: its result is computed
            // only if it is needed, and the state goes on as it was.
            Some(state) => {
                let result = Lazy::call(
                    function,
                    inputs,
                    node.span,
                    self.context.clone(),
                    code.node_fails(id),
                );
                self.values.push(pair(result, state));
                return Ok(());
            }
            None => {}
        }
        self.start_call(&function, inputs, node.span)
    }

    /// Starts a call of `function` with `inputs`, made at `span`, whose
    /// result is pushed once it returns.
    fn start_call(
        &mut self,
        function: &Function,
        inputs: CallInputs,
        span: Span,
    ) -> Result<(), EvalError> {
        self.enter_call(function, inputs, span, None)
    }

    fn enter_call(
        &mut self,
        function: &Function,
        mut inputs: CallInputs,
        span: Span,
        explain: Option<Lazy>,
    ) -> Result<(), EvalError> {
        if self.calls == MAX_CALL_DEPTH {
            return Err(EvalError::new(ErrorKind::CallTooDeep, span));
        }
        let program = self.program;
        let body = program.body(function.body());
        let (fragment, body_id) = function.body();
        if let Some(plans) = function.inputs() {
            // As at a direct call, the conversion waits for a read of
            // the parameter. Omitted arguments still take their defaults.
            let visible = &mut inputs.as_mut_slice()[usize::from(body.is_method())..];
            for (slot, plan) in visible.iter_mut().zip(plans.iter()) {
                if let Some(plan) = plan
                    && let Some(value) = slot.take()
                {
                    *slot = Some(coerce(program, value, plan, span, &self.context));
                }
            }
        }
        // A call of the library from the author's code runs in a context
        // of its own, which the values it makes hold: see
        // `Activation::entering`.
        if let Some(call) = program.library_entered(span, function.body()) {
            let outer = self.context.clone();
            self.context = Some(Activation::entering(outer.clone(), call));
            self.tasks.push(Task::Restore(outer));
        }
        let env = run_with_slots(
            program,
            fragment,
            body_id,
            inputs,
            function.outer(),
            &self.context,
            &mut self.call_slots,
        );
        self.calls += 1;
        self.tasks.push(Task::Return(span));
        if let Some(state) = explain {
            let report = explain::Report::new(program, function, &self.call_slots, state);
            self.tasks.push(Task::Explained(Box::new(report)));
        }
        // A single wide call should not keep a large buffer for the
        // rest of this run. In all cases release the values now.
        if self.call_slots.capacity() > 256 {
            self.call_slots = Vec::new();
        } else {
            self.call_slots.clear();
        }
        self.tasks.push(Task::Eval(
            body.entry_node().expect("a function's body has an entry"),
        ));
        self.envs.push(env);
        Ok(())
    }

    /// Starts the loop node `id`.
    fn loop_start(&mut self, id: NodeId) -> Result<(), EvalError> {
        let NodeKind::Loop(node) = &self.code().node(id).kind else {
            unreachable!("only a loop starts");
        };
        let items = match node.iterate {
            Iterate::Nothing => Items::Nothing,
            // An iterator keeps its marks: its `next` is found by them.
            iterate @ (Iterate::Pull { .. } | Iterate::Stream) => {
                let value = self.pop();
                let Value::Function(pull) = self.pop().plain() else {
                    unreachable!("the checker gives a loop that pulls a function to pull with");
                };
                pulled_items(iterate, value, pull)
            }
            iterate => match (iterate, self.pop().plain()) {
                (Iterate::List { positions }, Value::List(list)) => Items::List {
                    cursor: Cursor::new(&list),
                    positions,
                },
                (Iterate::Range, value) => {
                    let range = value.into_range();
                    range
                        .ends()
                        .map_err(|kind| EvalError::new(kind, self.code().node(id).span))?;
                    Items::Range(range)
                }
                (Iterate::String, Value::String(text)) => Items::String { text, offset: 0 },
                (Iterate::Object { bind }, Value::Object(object)) => Items::Object {
                    object,
                    next: 0,
                    keys: node.keys.clone(),
                    bind: bind.then(|| (self.context.clone(), self.code().node(id).span)),
                },
                _ => unreachable!("the checker guarantees what a loop iterates"),
            },
        };
        let program = self.program;
        let env = self.env();
        let mut carried: Vec<_> = node
            .initial
            .iter()
            .map(|slot| env.slot(program, *slot).clone())
            .collect();
        if let Some(plans) = Fold::plan(env.fragment, self.code(), node, &items) {
            for (slot, plan) in carried.iter_mut().zip(plans) {
                let fails = self.code().body(node.body).slot_fails(plan.slot);
                *slot = Lazy::fold(plan, slot.clone(), self.context.clone(), fails);
            }
            self.loop_result(node, carried, Vec::new(), None);
            return Ok(());
        }
        let outer = self
            .code()
            .body(node.body)
            .outer_captures()
            .iter()
            .map(|slot| env.slot(program, *slot).clone())
            .collect();
        self.tasks.push(Task::LoopNext(Box::new(Looping {
            id,
            outer,
            items,
            carried,
            slots: Vec::with_capacity(self.code().body(node.body).slot_count()),
            collected: Vec::new(),
            returned: None,
        })));
        Ok(())
    }

    /// Runs a loop's next iteration, or finishes it. An item that is pulled
    /// is first pulled, by a call whose result [`loop_pulled`] takes.
    ///
    /// [`loop_pulled`]: Self::loop_pulled
    fn loop_next(&mut self, mut looping: Box<Looping>) {
        if let Items::Pull { state, pull, .. } = &looping.items {
            let span = self.code().node(looping.id).span;
            let call = Lazy::call(
                pull.clone(),
                state.clone(),
                span,
                self.context.clone(),
                true,
            );
            self.tasks.push(Task::LoopPulled(looping));
            self.force_later(call);
            return;
        }
        match looping.items.next(self.program, &mut looping.slots) {
            Ok(true) => {}
            Ok(false) => {
                self.loop_finish(*looping);
                return;
            }
            // The loop has reached a rest of its list: computed, it gives
            // the items after, and the loop goes on.
            Err(rest) => {
                self.tasks.push(Task::LoopNext(looping));
                self.tasks.push(Task::Discard);
                self.force(&rest);
                return;
            }
        };
        self.loop_iterate(looping);
    }

    /// Goes on with what a loop's `pull` gave, on the top of the value
    /// stack: the next item and the rest, or `none`, or for a stream the
    /// next item, or `none`. A rest that is a list, a range or a string is
    /// iterated as one from there.
    fn loop_pulled(&mut self, mut looping: Box<Looping>) {
        let given = self.pop().plain();
        let Items::Pull {
            state,
            pull,
            positions,
            next,
            stream,
        } = &mut looping.items
        else {
            unreachable!("only a loop that pulls is given what it pulled");
        };
        let item = match (given, *stream) {
            (Value::None, _) => {
                self.loop_finish(*looping);
                return;
            }
            (item, true) => Lazy::done(item),
            (Value::List(pair), false) => {
                let [item, rest] = pair.known() else {
                    unreachable!("the checker guarantees an iterator gives an item and the rest");
                };
                *state = rest.clone();
                item.clone()
            }
            _ => unreachable!("the checker guarantees what an iterator gives"),
        };
        let position = *next;
        *next += 1;
        if *positions {
            let position = i64::try_from(position).expect("loops run fewer than 2 ** 63 times");
            looping.slots.push(Lazy::done(Value::from(position)));
        }
        looping.slots.push(item);
        // A rest that is already computed and is a built-in sequence is
        // iterated as one from here, without calling `next` for each item,
        // unless positions are counted, which go on from this loop's.
        if !*stream
            && !*positions
            && let Some(rest) = state.value()
        {
            let native = pulled_items(Iterate::Pull { positions: false }, rest, pull.clone());
            if !matches!(native, Items::Pull { .. }) {
                looping.items = native;
            }
        }
        self.loop_iterate(looping);
    }

    /// Runs an iteration with its item already in its slots.
    fn loop_iterate(&mut self, mut looping: Box<Looping>) {
        let program = self.program;
        let fragment = self.env().fragment;
        let NodeKind::Loop(node) = &self.code().node(looping.id).kind else {
            unreachable!("only a loop runs iterations");
        };
        looping.slots.append(&mut looping.carried);
        let env = initialize(
            program,
            fragment,
            node.body,
            &mut looping.slots,
            &looping.outer,
            &self.context,
            &[],
        );
        // An unconditional exit has no control code to run.
        if let NodeKind::Const(Value::Int(index)) = &self.code().node(node.control).kind {
            let index = index
                .to_i64()
                .and_then(|index| usize::try_from(index).ok())
                .expect("the checker gives exits small indexes");
            return self.loop_exit(looping, index);
        }
        self.tasks.push(Task::LoopExit(looping));
        self.tasks.push(Task::Leave);
        self.tasks.push(Task::Eval(node.control));
        self.envs.push(env);
    }

    /// Keep just the slots the next iteration or the result can read.
    fn loop_exit(&mut self, mut looping: Box<Looping>, index: usize) {
        let NodeKind::Loop(node) = &self.code().node(looping.id).kind else {
            unreachable!("only a loop runs iterations");
        };
        let exit = &node.exits[index];
        let slots = &mut looping.slots;
        looping
            .carried
            .extend(exit.carried.iter().map(|slot| slots[slot.index()].clone()));
        if let Some(value) = exit.value {
            let value = slots[value.index()].clone();
            if exit.kind == ExitKind::Return {
                looping.returned = Some(value);
            } else {
                looping.collected.push(value);
            }
        }
        slots.clear();
        match exit.kind {
            ExitKind::Next | ExitKind::Skip => self.tasks.push(Task::LoopNext(looping)),
            ExitKind::Stop | ExitKind::Return => self.loop_finish(*looping),
        }
    }

    /// Pushes the value of a loop that has stopped: an object of its
    /// carried bindings' values, then the list it collected, if it
    /// collects.
    fn loop_finish(&mut self, looping: Looping) {
        let NodeKind::Loop(node) = &self.code().node(looping.id).kind else {
            unreachable!("only a loop finishes");
        };
        self.loop_result(node, looping.carried, looping.collected, looping.returned);
    }

    fn loop_result(
        &mut self,
        node: &crate::ir::LoopNode,
        mut fields: Vec<Lazy>,
        collected: Vec<Lazy>,
        returned: Option<Lazy>,
    ) {
        if node.collect {
            fields.push(Lazy::done(Value::List(List::new(collected))));
        }
        if node.returns {
            fields.push(Lazy::done(Value::Bool(returned.is_some())));
            fields.push(returned.unwrap_or_else(|| Lazy::done(Value::None)));
        }
        let names: Vec<FieldName> = (0..fields.len())
            .map(|index| {
                let name: Arc<str> = index.to_string().into();
                FieldName::named(name.clone(), name)
            })
            .collect();
        let shape = Arc::new(Shape::new(names));
        self.values
            .push(Value::Object(Object::new(shape, fields.into_boxed_slice())));
    }

    /// Count only the first transition into running, never a resumption.
    fn start_value(&mut self, lazy: &Lazy, need: Option<Span>, place: Span) {
        if self.profile.is_some() {
            let event = if self.step {
                EvaluationEvent::Step
            } else {
                EvaluationEvent::Started
            };
            self.observe(place, event, need);
        }
        self.begin_computing(lazy, need);
    }

    /// Arranges for `lazy`, whose computation is starting, to be given the
    /// value computed, and computes it in the context it was made in. The
    /// code at `need`, if given, needed it.
    fn begin_computing(&mut self, lazy: &Lazy, need: Option<Span>) {
        let context = lazy.context();
        let same = match (&self.context, context) {
            (None, None) => true,
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            _ => false,
        };
        if !same {
            let outer = std::mem::replace(&mut self.context, context.clone());
            self.tasks.push(Task::Restore(outer));
        }
        self.tasks.push(Task::Fill {
            lazy: lazy.clone(),
            need,
            values: height(self.values.len()),
            envs: height(self.envs.len()),
            step: std::mem::take(&mut self.step),
        });
        #[cfg(feature = "cut-check")]
        {
            self.cut_due = true;
        }
    }

    /// Pushes a lazy value, after computing it if it has not been.
    fn force(&mut self, lazy: &Lazy) {
        self.force_at(lazy, None);
    }

    fn load(&mut self, slot: SlotRef, lazy: Lazy, span: Span) {
        self.text.observe(slot, &lazy);
        self.force_at(&lazy, Some(span));
    }

    /// Pushes a lazy value, after computing it if it has not been, as
    /// [`Machine::force_at`] does, as a step of a block if `step`.
    fn force_as(&mut self, lazy: &Lazy, need: Option<Span>, step: bool) {
        self.step = step;
        self.force_at(lazy, need);
        self.step = false;
    }

    /// Pushes a lazy value, after computing it if it has not been. The code
    /// at `need`, if given, needs it, as a failure's trace says.
    fn force_at(&mut self, lazy: &Lazy, need: Option<Span>) {
        if let Some(value) = lazy.computed() {
            if self.profile.is_some()
                && let Some(at) = need
            {
                self.observe(at, EvaluationEvent::Reused, None);
            }
            self.values.push(value.clone());
            return;
        }
        let mut state = lazy.lock();
        self.graph.identities.remember(lazy, &mut state);
        match &mut *state {
            State::Entry => {
                let fragment = self.program.entry();
                let root = self.program.root();
                let span = self.program.fragment(fragment).node(root).span;
                *state = State::running(span, self.run);
                drop(state);
                self.start_value(lazy, need, span);
                let entry = Arc::default();
                self.entry = Arc::downgrade(&entry);
                self.tasks.push(Task::EndEntry(entry));
                self.tasks.push(Task::Leave);
                self.tasks.push(Task::Eval(root));
                self.envs.push(self.graph.root(fragment));
            }
            // Computed since it was looked at above.
            State::Done => {
                drop(state);
                if self.profile.is_some()
                    && let Some(at) = need
                {
                    self.observe(at, EvaluationEvent::Reused, None);
                }
                let value = lazy.computed().expect("a value is set before it is done");
                self.values.push(value.clone());
            }
            // Another strand may have computed the value, including a
            // failing input defined outside this value's own try.
            State::Failed(error, target) => {
                self.tasks
                    .push(Task::Rethrow(error.clone(), target.clone()));
            }
            // A call answered with an error throws it here, where this call
            // is written, as the first call that needed the answer did.
            State::Refused(error) => {
                let error = match error.error.as_ref().filter(|_| !error.is_abort()) {
                    Some(value) => thrown((**value).clone(), need.unwrap_or(error.span)),
                    None => (**error).clone(),
                };
                drop(state);
                self.tasks.push(Task::Fail(Box::new(error)));
            }
            State::Operation { op, args, place } => {
                let (op, args, place) = (*op, std::mem::take(args), *place);
                *state = State::running(place, self.run);
                drop(state);
                self.start_value(lazy, need, place);
                self.perform(op, &args, place);
            }
            State::HostCall {
                callable,
                args,
                instance,
                span,
            } => {
                let (callable, args, instance, span) = (
                    callable.take().expect("the call has a target"),
                    std::mem::take(args),
                    instance.take(),
                    *span,
                );
                *state = State::running(span, self.run);
                drop(state);
                self.start_value(lazy, need, span);
                self.tasks.push(Task::CallFromHost(args, instance, span));
                self.force(&callable);
            }
            State::Rest { step, span } => {
                let span = *span;
                let step = step.take().expect("a pending rest has a step");
                let step = state.made().begin_rest(step);
                *state = State::running(span, self.run);
                drop(state);
                self.start_value(lazy, need, span);
                self.tasks.push(Task::Rest(step, span));
            }
            State::Fold { plan, source } => {
                let initial = source.take().expect("a reduction starts with a value");
                let plan = plan.clone();
                *state = State::running(plan.span, self.run);
                drop(state);
                self.start_value(lazy, need, plan.span);
                let read = plan.read;
                self.tasks.push(Task::Fold(plan));
                self.tasks.push(Task::Resume(initial, Some(read), false));
            }
            State::Pending {
                fragment,
                body,
                slot,
                env,
            } => {
                let (fragment, body_id) = (*fragment, *body);
                let code = self.program.fragment(fragment);
                let body = code.body(body_id);
                let (slot, values) = (*slot, std::mem::take(env));
                let initializer = body
                    .initializer(slot)
                    .expect("an input is given its value, so it is never pending");
                let node = code.node(initializer);
                *state = State::running(node.span, self.run);
                drop(state);
                #[cfg(test)]
                self.graph.began();
                self.start_value(lazy, need, node.span);
                // A parameter often just reads its input. Keep the
                // slot's own recipe, Fill and failure trace, but skip
                // the environment and lookup. Schedule the read so long
                // chains of aliases never recurse.
                if let NodeKind::Load(read) = node.kind
                    && let Captured::Inline(Some(input)) = values
                {
                    debug_assert_eq!(body.captures(slot), [read]);
                    self.tasks.push(Task::LoadCaptured(read, input, node.span));
                    return;
                }
                if let NodeKind::Const(value) = &node.kind {
                    self.values.push(value.clone());
                    return;
                }
                self.tasks.push(Task::Leave);
                self.tasks.push(Task::Eval(initializer));
                self.envs.push(Env {
                    fragment,
                    body: body_id,
                    code: Code::Initializer(slot),
                    values,
                });
            }
            State::Coerce {
                source,
                coercion,
                span,
            } => {
                let source = source
                    .take()
                    .expect("a value being converted has its source");
                let (coercion, span) = (coercion.clone(), *span);
                *state = State::running(span, self.run);
                drop(state);
                self.start_value(lazy, need, span);
                self.tasks.push(Task::Convert(coercion, span));
                // As a task, so that a chain of conversions, as a loop that
                // gives a typed binding a value holding the one before
                // makes, does not recurse.
                self.tasks.push(Task::Force(source));
            }
            State::Bind {
                source,
                object,
                span,
            } => {
                let source = source.take().expect("a value being bound has its source");
                let (object, span) = (object.clone(), *span);
                *state = State::running(span, self.run);
                drop(state);
                self.start_value(lazy, need, span);
                self.tasks.push(Task::Bind(object));
                self.tasks.push(Task::Force(source));
            }
            State::Call {
                function,
                inputs,
                span,
            } => {
                let function = function.clone();
                let inputs = std::mem::replace(inputs, CallInputs::One(None));
                let span = *span;
                *state = State::running(span, self.run);
                drop(state);
                #[cfg(any(test, feature = "count-cells"))]
                crate::lazy::count::call_begun();
                self.start_value(lazy, need, span);
                if let Err(error) = self.start_call(&function, inputs, span) {
                    self.tasks.push(Task::Fail(Box::new(error)));
                }
            }
            // Work set aside, taken up here, on top of this strand's own, in
            // the place of the value's computation: but only once what it
            // waits for is settled. Otherwise this strand waits too, for the
            // call at the end of the chain of values each waiting for the
            // next.
            // Work whose chain ends at a value this run is computing is taken
            // up too: so that the value is needed again where the work needs
            // it, and the cycle is found there, as it would be had the work
            // never been set aside (see [`Machine::cycle`]).
            State::Suspended { work, .. } => {
                let known = self.ready.last().is_some_and(|ready| ready.same(lazy));
                if known {
                    self.ready.pop();
                } else if waits_for(work).is_some() {
                    drop(state);
                    self.ready.clear();
                    // From the value itself, so that its own work is followed
                    // with the rest.
                    match self.follow(Wait::Value(lazy.clone()), true) {
                        Ok(passed) => {
                            // Each value passed is taken up next, in turn,
                            // by the top task of the work before: it need
                            // not be followed again. The first is this one.
                            self.ready = passed;
                            self.ready.reverse();
                            if self.ready.last().is_some_and(|first| first.same(lazy)) {
                                self.ready.pop();
                            }
                            self.take_up_value(lazy, need);
                        }
                        // A call an earlier one's failure overtook is never
                        // answered by a host that keeps the order: the work
                        // is taken up, so that what waits for the failed
                        // call's step is on this strand when it stops for
                        // the call (see [`Machine::overtaken`]).
                        Err((call, ..)) if self.overtaken_on(call).is_some() => {
                            self.take_up_value(lazy, need);
                        }
                        Err((call, settle, place, found)) => {
                            self.tasks.push(Task::Resume(lazy.clone(), need, self.step));
                            self.found = found;
                            let steps = self.found.iter().filter_map(Mark::step);
                            let steps = steps.chain(self::steps(&self.tasks));
                            let chain = chain_of(place, steps.chain(self.below.steps()));
                            self.stopping = Some(RawDemand {
                                call,
                                place,
                                chain,
                                settle,
                            });
                        }
                    }
                    return;
                }
                drop(state);
                self.take_up_value(lazy, need);
            }
            // A value computed from itself, as a function can do through a
            // binding that calls it, is a cycle, and every value of it
            // fails, once the tasks run. A value another run is computing
            // is waited for, unless that would never end: see
            // [`crate::graph`].
            State::Running { span, by, .. } => {
                let (span, by) = (*span, *by);
                drop(state);
                if by == self.run {
                    return self.cycle(lazy, need);
                }
                match self.graph.wait_for(self.run, lazy) {
                    // The run computing it runs on this thread, below this
                    // one: this is a request made inside a host's callback,
                    // which cannot wait for the request that called.
                    Waited::DependsOnItself => self.tasks.push(Task::Fail(Box::new(
                        EvalError::new(ErrorKind::DependsOnItself, span),
                    ))),
                    // It needs, through the values other runs compute, a
                    // value this run computes: a cycle, part of it on this
                    // run's stack and part on others'. The part here is set
                    // aside, for the run that waits for it to take up, so
                    // that the cycle is found on one stack.
                    Waited::Cycle(mine) => self.hand_over(lazy, need, &mine),
                    // It is computed, or failed, or another run computes it
                    // now, or its work is set aside: look again.
                    Waited::Changed => self.force_at(lazy, need),
                    // It waits for a host's callback on another thread: wait
                    // for the call, as for a result not given.
                    Waited::Call(calling) => {
                        self.tasks.push(Task::Resume(lazy.clone(), need, self.step));
                        self.stopping = Some(RawDemand {
                            call: calling.call,
                            place: calling.place,
                            chain: chain(&self.tasks, &self.below, calling.place),
                            settle: calling.settle,
                        });
                    }
                }
            }
        }
    }

    /// Follows what a piece of work waits for, `wait`, through each value
    /// suspended in turn, to its end: a value that is not suspended, or
    /// a result. `Ok` if the work can go on: the value is not suspended, or
    /// the result is given, with the suspended values it passed, in turn.
    /// A value not suspended may be one this run is computing: taken up,
    /// the work then needs it, and finds a cycle.
    /// Otherwise the call whose result is not given, what settles it, where
    /// the call is written, and the marks of the work, innermost first.
    fn follow(&self, wait: Wait, resume: bool) -> Result<Vec<Lazy>, FollowedTo> {
        let mut found = Vec::new();
        let mut passed = Vec::new();
        let mut step = self.step;
        let waiting = follow_wait(wait, |lazy, work| {
            step |= matches!(work.tasks.last(), Some(Task::Resume(_, _, true)));
            // The piece followed last is the top of the work. Append
            // each piece bottom first so one reversal orders them all.
            found.extend(marks(&work.tasks).rev());
            passed.push(lazy.clone());
            true
        });
        match waiting {
            // A helper above the step could not tell whether the owner
            // can run ahead of this ordered call. Rejoin the step and let
            // its owner decide with the whole continuation present.
            Some((_, _, _, true)) if resume && step => Ok(passed),
            Some((call, settle, place, _)) => {
                found.reverse();
                Err((call, settle, place, found))
            }
            None => Ok(passed),
        }
    }

    /// Takes up the work of `lazy`, which was suspended and whose wait is
    /// settled, unless another strand has since: then needs it as anything
    /// else does. The code at `need`, if given, needs it; but a failure in
    /// the work records what needed the value when its computation began,
    /// as it would have, had the work not been set aside.
    fn take_up_value(&mut self, lazy: &Lazy, need: Option<Span>) {
        let mut state = lazy.lock();
        let State::Suspended {
            span,
            work,
            need: began,
            waited,
            doom,
        } = &mut *state
        else {
            drop(state);
            return self.force_at(lazy, need);
        };
        let work = std::mem::replace(work, Box::new(Strand::empty()));
        let (began, waited) = (*began, *waited);
        *state = State::Running {
            span: *span,
            by: self.run,
            waited: false,
            // Where this strand needs it, which a cycle found in the work
            // follows: see [`Machine::cycle`].
            read: Some(need),
            doom: doom.take(),
        };
        drop(state);
        // A run that set the work aside waits for it to be taken up.
        self.finished(waited);
        if !Weak::ptr_eq(&self.entry, &work.entry) {
            self.tasks.push(Task::RestoreEntry(self.entry.clone()));
        }
        self.begin_computing(lazy, began);
        // Taking work up is not a computation beginning.
        #[cfg(feature = "cut-check")]
        {
            self.cut_due = false;
        }
        self.take_up(*work);
    }

    /// Fails every value of a cycle: `entered`, which this strand is
    /// computing and the code at `need` needs again, and each value whose
    /// computation began above it on the strand, each needed by the one
    /// below it, the last needing `entered`.
    ///
    /// Each fails as itself, with "depends on itself" at its own place,
    /// whichever value of the cycle was needed first: so a later need of
    /// any of them, and a `try` around any of their code, sees the same on
    /// every run (the reviewer's ruling 3 on step 6). Its trace goes around
    /// the cycle from what its own code needs to it again, through the
    /// steps between each value and the next, so it is the same however the
    /// cycle was entered; what needed it from outside the cycle is not
    /// part of it. The failure goes on from each value as from any failed
    /// value, in the context `entered` was made in, to the `try` that
    /// catches a failure there, which is below every value of the cycle.
    /// No `try` that a value of the cycle runs catches it: whatever it gave
    /// would be the value of the cycle that needs it.
    fn cycle(&mut self, entered: &Lazy, need: Option<Span>) {
        /// A piece of the cycle, from the top of the strand.
        enum Part {
            /// A step of a trace between two values.
            Step(TraceStep),
            /// A value, at its place, and where the value below it needs
            /// it, if a trace would say.
            Value(Lazy, Span, Option<Span>),
        }
        let at = self
            .tasks
            .iter()
            .rposition(|task| matches!(task, Task::Fill { lazy, .. } if lazy.same(entered)))
            .expect("a value this run computes has its `Fill` on its strand");
        let mut parts = Vec::new();
        for (index, task) in self.tasks[at..].iter().enumerate().rev() {
            match task {
                Task::Return(span) => parts.push(Part::Step(TraceStep::Call(*span))),
                Task::Fill {
                    lazy, need: began, ..
                } => {
                    let (span, read) = lazy
                        .running_at()
                        .expect("a value with its `Fill` on a strand is being computed");
                    // What needs it in the cycle: for `entered`, the code
                    // that needs it again; for a value whose work was taken
                    // up, the code that took it up.
                    let reader = if index == 0 {
                        need
                    } else {
                        read.unwrap_or(*began)
                    };
                    parts.push(Part::Value(lazy.clone(), span, reader));
                }
                // So that a `try` in the cycle cannot catch its failure.
                Task::TryEnd(frame) => frame.activation.finish(),
                Task::Unwinding(unwinding) => unwinding.frame.activation.finish(),
                _ => {}
            }
        }
        let family = self.program.error_family();
        let mut first = None;
        for (index, part) in parts.iter().enumerate() {
            let Part::Value(lazy, span, _) = part else {
                continue;
            };
            let mut error = EvalError::new(ErrorKind::DependsOnItself, *span);
            error.error = family
                .and_then(|family| error.kind.to_value(family))
                .map(Box::new);
            // From the part below it on the strand, around to it again.
            let around = (1..parts.len()).map(|ahead| &parts[(index + ahead) % parts.len()]);
            for part in around {
                let step = match part {
                    Part::Step(step) => *step,
                    Part::Value(_, _, Some(reader)) => TraceStep::Value(*reader),
                    Part::Value(_, _, None) => continue,
                };
                if error.trace.len() >= MAX_TRACE {
                    break;
                }
                record(&mut error, step);
            }
            let error = Arc::new(error);
            if lazy.same(entered) {
                first = Some(error.clone());
            }
            lazy.doom(error);
        }
        let first = first.expect("the value entered is a value of its cycle");
        self.tasks
            .push(Task::Rethrow(first, entered.context().clone()));
    }

    /// Sets aside the part of a cycle on this strand, for the run that
    /// waits for `mine` to take up and find the cycle on its own stack: the
    /// code at `need` needs `lazy`, which another run computes, and which
    /// needs, through the values other runs compute, `mine`, which this
    /// strand computes. The strand is cut at `mine` and every value above
    /// it, its top task needing `lazy` again, and blocks until a run has
    /// taken `mine` up: then it needs `mine` again, and waits for that run
    /// to finish it, or fail it, as for any value another run computes.
    ///
    /// A run that took the work up and found itself in a cycle with another
    /// thread would hand it on again, so each hand-over takes the cycle off
    /// one run, which then waits, until one run holds all of it.
    fn hand_over(&mut self, lazy: &Lazy, need: Option<Span>, mine: &Lazy) {
        self.tasks.push(Task::Resume(lazy.clone(), need, self.step));
        let at = self
            .tasks
            .iter()
            .rposition(|task| matches!(task, Task::Fill { lazy, .. } if lazy.same(mine)))
            .expect("a value this run computes has its `Fill` on its strand");
        let cut = self.set_aside(at);
        let (lowest, need, step) = cut.into_iter().next().expect("the value is cut");
        self.tasks.push(Task::Resume(lowest.clone(), need, step));
        self.graph.wait_taken(self.run, &lowest);
    }

    fn clean(&mut self, cleanup: Cleanup, failure: Option<(Arc<EvalError>, Context)>) {
        let value = cleanup.value.clone();
        let place = cleanup.place;
        self.tasks.push(Task::Cleaning(cleanup, failure));
        self.force_at(&value, Some(place));
    }

    /// An independent line can't inherit the ordering of a previous
    /// pending call. Neither may cleanup be registered if acquisition
    /// fails. Drain the enclosing scopes from outermost to innermost.
    fn before_scope(&mut self, id: NodeId) -> bool {
        let mut earlier = match self.entry.upgrade() {
            Some(steps) => steps.take(),
            None => self.line.steps().take(),
        };
        let mut parents = Vec::new();
        let mut context = self.context.as_ref();
        while let Some(active) = context {
            if let Some(steps) = active.steps() {
                parents.push(steps);
            }
            context = active.parent().as_ref();
        }
        for steps in parents.into_iter().rev() {
            earlier.extend(steps.take());
        }
        if earlier.is_empty() {
            return false;
        }
        self.tasks.push(Task::Eval(id));
        self.await_steps(earlier);
        true
    }

    fn eval(&mut self, id: NodeId) {
        let code = self.code();
        let kind = &code.node(id).kind;
        match kind {
            NodeKind::Const(value) => self.values.push(value.clone()),
            NodeKind::Parallel { .. } | NodeKind::Defer { .. } if self.before_scope(id) => {}
            NodeKind::Parallel { names, branches } => self.start_group(names, branches),
            &NodeKind::Defer { body, cleanup } => {
                let node = code.node(cleanup);
                let value = match node.kind {
                    NodeKind::Load(slot) => self.env().slot(self.program, slot).clone(),
                    NodeKind::Global(global) => self
                        .graph
                        .global(self.program.linked(self.env().fragment, global)),
                    _ => unreachable!("cleanup has its own slot"),
                };
                self.tasks.push(Task::Deferred(Cleanup {
                    value,
                    place: node.span,
                    line: self.order_line().clone(),
                    waiting: None,
                }));
                self.tasks.push(Task::Eval(body));
            }
            &NodeKind::EndDefers { count, next } => {
                self.end_defers(count, next);
            }
            NodeKind::Load(slot) => {
                let lazy = self.env().slot(self.program, *slot).clone();
                self.load(*slot, lazy, code.node(id).span);
            }
            // Read as a slot is, so that what needed it, and a value that
            // needs itself, are found as for a slot.
            NodeKind::Global(global) => {
                let global = self.program.linked(self.env().fragment, *global);
                let lazy = self.graph.global(global);
                self.force_at(&lazy, Some(code.node(id).span));
            }
            &NodeKind::Bind(function, this) => {
                let object = self.env().slot(self.program, this).clone();
                self.tasks.push(Task::Bind(object));
                self.tasks.push(Task::Eval(function));
            }
            &NodeKind::KeepOwn(function) => {
                self.tasks.push(Task::KeepOwn);
                self.tasks.push(Task::Eval(function));
            }
            NodeKind::Field(object, index) => {
                self.tasks.push(Task::GetField(*index));
                self.tasks.push(Task::Eval(*object));
            }
            NodeKind::FieldNamed { object, .. } => {
                self.tasks.push(Task::GetFieldNamed(id));
                self.tasks.push(Task::Eval(*object));
            }
            NodeKind::Definition { object, .. } => {
                self.tasks.push(Task::GetDefinition(id));
                self.tasks.push(Task::Eval(*object));
            }
            NodeKind::Call { callee, .. } | NodeKind::CallInPlace { callee, .. } => {
                self.tasks.push(Task::Call(id));
                self.tasks.push(Task::Eval(*callee));
            }
            NodeKind::And(first, _)
            | NodeKind::Or(first, _)
            | NodeKind::If {
                condition: first, ..
            }
            | NodeKind::Match {
                scrutinee: first, ..
            } => {
                self.tasks.push(Task::Choose(id));
                self.tasks.push(Task::Eval(*first));
            }
            NodeKind::Unreachable => unreachable!("the checker guarantees nothing needs this"),
            // Its steps in order, then its value: pushed in reverse.
            NodeKind::Guarded(nodes) => {
                let (value, steps) = nodes.split_last().expect("a guarded node has its value");
                self.tasks.push(Task::Apply(id));
                self.tasks.push(Task::Eval(*value));
                self.tasks
                    .extend(steps.iter().rev().copied().map(Task::Step));
            }
            // The entry of an `extern fn`'s body, which a call has just
            // started: its place is the call's, whose return is on top.
            NodeKind::Operation { op, inputs } => {
                let place = match self.tasks.last() {
                    Some(Task::Return(span)) => *span,
                    _ => code.node(id).span,
                };
                self.tasks.push(Task::Issue(id, place));
                // The inputs the host needs, in order, so pushed in
                // reverse; each is left in its lazy value.
                let env = self.envs.last().expect("code is running");
                self.tasks.extend(
                    inputs
                        .iter()
                        .zip(self.graph.needs(*op))
                        .rev()
                        .filter_map(|(slot, need)| prepare(env.slot(self.program, *slot), *need)),
                );
            }
            NodeKind::Fail(kind) => self.tasks.push(Task::Fail(Box::new(EvalError::new(
                kind.clone(),
                code.node(id).span,
            )))),
            NodeKind::Try(node) => self.start_try(id, node),
            // The error is computed in full, then thrown.
            &NodeKind::Throw(error, cause) => {
                self.tasks.push(Task::Apply(id));
                if let Some(cause) = cause {
                    self.tasks.push(Task::Complete);
                    self.tasks.push(Task::Eval(cause));
                }
                self.tasks.push(Task::Complete);
                self.tasks.push(Task::Eval(error));
            }
            &NodeKind::Builtin(crate::Builtin::InspectIdentity, value) => {
                let NodeKind::Load(input) = code.node(value).kind else {
                    unreachable!("a primitive reads its input slot")
                };
                let value = self.inspect_identity(input);
                self.values.push(value);
            }
            &NodeKind::Builtin(builtin, value) => {
                self.tasks.push(Task::Apply(id));
                if builtin.need(0) == Need::Complete {
                    self.tasks.push(Task::Complete);
                }
                self.tasks.push(Task::Eval(value));
            }
            NodeKind::BuiltinMany(crate::Builtin::InspectExplain, inputs) => {
                self.tasks.push(Task::Explain(id));
                self.tasks.push(Task::Eval(inputs[0]));
            }
            NodeKind::BuiltinMany(builtin, arguments) => {
                self.tasks.push(if *builtin == crate::Builtin::DataDecode {
                    Task::DecodeData(code.node(id).span)
                } else {
                    Task::Apply(id)
                });
                for (index, argument) in arguments.iter().enumerate().rev() {
                    if builtin.need(index) == Need::Complete {
                        self.tasks.push(Task::Complete);
                    }
                    self.tasks.push(Task::Eval(*argument));
                }
            }
            // The reason for an abort is computed in full.
            &NodeKind::Abort(value) => {
                self.tasks.push(Task::Apply(id));
                self.tasks.push(Task::Complete);
                self.tasks.push(Task::Eval(value));
            }
            NodeKind::Loop(node) => {
                // The function that pulls, if any, under what it iterates.
                self.tasks.push(Task::LoopStart(id));
                self.tasks.extend(node.iterable.map(Task::Eval));
                self.tasks.extend(node.pull.map(Task::Eval));
            }
            &NodeKind::Index(Sequence::List, base, index) => {
                self.tasks.push(Task::GetItem(id));
                self.tasks.push(Task::Eval(index));
                self.tasks.push(Task::Eval(base));
            }
            &NodeKind::Compare(_, CmpKind::Deep, left, right) => {
                self.tasks.push(Task::Equality(id));
                self.tasks.push(Task::Eval(right));
                self.tasks.push(Task::Eval(left));
            }
            // The function that gives a form, under the value in full.
            NodeKind::ShowBy { value, by } => {
                self.tasks.push(Task::Show(id));
                self.tasks.push(Task::Complete);
                self.tasks.push(Task::Eval(*value));
                self.tasks.push(Task::Eval(by.project));
            }
            // The function that projects, under the key in full.
            NodeKind::KeyBy { value, by } => {
                self.tasks.push(Task::KeyBy(id));
                self.tasks.push(Task::Complete);
                self.tasks.push(Task::Eval(*value));
                self.tasks.push(Task::Eval(by.project));
            }
            // The function that projects, if any, under the list of pairs.
            NodeKind::Gather { pairs, by, .. } => {
                self.tasks.push(Task::Gather(id));
                self.tasks.push(Task::Eval(*pairs));
                self.tasks
                    .extend(by.as_ref().map(|by| Task::Eval(by.project)));
            }
            // The function that projects, under the operands.
            NodeKind::EqualBy {
                left, right, by, ..
            } => {
                self.tasks.push(Task::Equality(id));
                self.tasks.push(Task::Eval(*right));
                self.tasks.push(Task::Eval(*left));
                self.tasks.push(Task::Eval(by.project));
            }
            NodeKind::Contains {
                kind: ContainsKind::Item,
                needle,
                haystack,
                by,
                ..
            } => {
                self.tasks.push(Task::Contains(id));
                self.tasks.push(Task::Eval(*haystack));
                self.tasks.push(Task::Eval(*needle));
                self.tasks
                    .extend(by.as_ref().map(|by| Task::Eval(by.project)));
            }
            // Its keys are computed in full before it is made.
            NodeKind::Object(object) if !object.keys.is_empty() => {
                self.tasks.push(Task::Apply(id));
                for key in object.keys.iter().rev() {
                    self.tasks.push(Task::Complete);
                    self.tasks.push(Task::Eval(*key));
                }
                self.tasks
                    .extend(object.spreads.iter().rev().copied().map(Task::Eval));
            }
            &NodeKind::SpreadItems(operand) => {
                self.tasks.push(Task::SpreadItems);
                self.tasks.push(Task::Eval(operand));
            }
            &NodeKind::Lookup { object, key, .. } => {
                self.tasks.push(Task::Lookup(id));
                self.tasks.push(Task::Complete);
                self.tasks.push(Task::Eval(key));
                self.tasks.push(Task::Eval(object));
            }
            // A key looked for in an object is computed in full.
            &NodeKind::Contains {
                kind: ContainsKind::Key,
                needle,
                haystack,
                ..
            } => {
                self.tasks.push(Task::Apply(id));
                self.tasks.push(Task::Eval(haystack));
                self.tasks.push(Task::Complete);
                self.tasks.push(Task::Eval(needle));
            }
            &NodeKind::TestType {
                value,
                ty,
                check_signatures,
            } => {
                self.tasks.push(Task::TestType { check_signatures });
                self.tasks.push(Task::Eval(ty));
                self.tasks.push(Task::Eval(value));
            }
            NodeKind::Chain(operands, _) => {
                self.tasks.push(Task::ChainStep(id, 1));
                self.tasks.push(Task::Eval(operands[1]));
                self.tasks.push(Task::Eval(operands[0]));
            }
            _ => {
                self.tasks.push(Task::Apply(id));
                // Pushed in reverse, so operands are evaluated in order.
                self.tasks.extend(kind.operands().rev().map(Task::Eval));
            }
        }
    }

    /// Starts `try` node `id`: a run of its body, in an activation of its
    /// own, whose result is settled before the `try` gives it.
    fn start_try(&mut self, id: NodeId, node: &crate::ir::TryNode) {
        let program = self.program;
        let env = self.env();
        let (fragment, code) = (env.fragment, self.code());
        let captured = |body: BodyId| -> Box<[Lazy]> {
            code.body(body)
                .outer_captures()
                .iter()
                .map(|slot| env.slot(program, *slot).clone())
                .collect()
        };
        let outer = captured(node.body);
        let catch_outer = node.catch.map(captured).unwrap_or_default();
        let steps = self.graph.can_run_ahead.then(Arc::default);
        let activation = Activation::start(self.context.clone(), steps.as_ref());
        let context = Some(activation.clone());
        let (_, env) = run(program, fragment, node.body, Vec::new(), &outer, &context);
        self.tasks.push(Task::TryEnd(Box::new(TryFrame {
            activation: activation.clone(),
            steps,
            id,
            values: self.values.len(),
            envs: self.envs.len(),
            calls: self.calls,
            catch_outer,
        })));
        self.tasks.push(Task::Settle(activation));
        self.tasks.push(Task::Leave);
        self.tasks.push(Task::Eval(
            code.body(node.body)
                .entry_node()
                .expect("a `try`'s body has an entry"),
        ));
        self.envs.push(env);
        self.context = context;
    }

    /// Tries the arms of match node `id` on `value`, from arm `from`: runs
    /// the first that takes it, or evaluates the guard of the first whose
    /// test needs one.
    fn match_from(&mut self, id: NodeId, from: usize, value: Value) {
        let NodeKind::Match {
            tests,
            arms,
            guards,
            ..
        } = &self.code().node(id).kind
        else {
            unreachable!("only a match has arms");
        };
        for (arm, test) in tests.iter().enumerate().skip(from) {
            match test {
                ArmTest::Any => {}
                ArmTest::Kind(tests) => {
                    if !tests.iter().any(|test| passes(self.program, test, &value)) {
                        continue;
                    }
                }
                ArmTest::Guard(guard) => {
                    let guard = guards[*guard as usize];
                    self.tasks.push(Task::MatchGuard(id, arm, value));
                    self.tasks.push(Task::Eval(guard));
                    return;
                }
            }
            self.tasks.push(Task::Eval(arms[arm]));
            return;
        }
        unreachable!("the checker guarantees that some arm takes every value");
    }

    fn choose(&mut self, id: NodeId) {
        if let NodeKind::Match { .. } = &self.code().node(id).kind {
            let value = self.pop();
            self.match_from(id, 0, value);
            return;
        }
        let first = boolean(self.pop());
        let (stop_on, second) = match self.code().node(id).kind {
            NodeKind::And(_, second) => (false, second),
            NodeKind::Or(_, second) => (true, second),
            NodeKind::If { branches, .. } => {
                let branch = if first { branches[0] } else { branches[1] };
                self.tasks.push(Task::Eval(branch));
                return;
            }
            _ => unreachable!("only `And`, `Or`, `If` and `Match` choose"),
        };
        if first == stop_on {
            self.values.push(Value::Bool(first));
        } else {
            // The second operand's value is the result.
            self.tasks.push(Task::Eval(second));
        }
    }

    fn chain_step(&mut self, id: NodeId, index: usize) {
        let NodeKind::Chain(operands, comparisons) = &self.code().node(id).kind else {
            unreachable!("only chains step");
        };
        let right = self.pop();
        let left = self.pop();
        let (op, kind) = comparisons[index - 1];
        let holds = compare(op, kind, &left, &right);
        if !holds || index + 1 == operands.len() {
            self.values.push(Value::Bool(holds));
            return;
        }
        // The right operand is the next comparison's left: keep its value,
        // so that it is computed once.
        self.values.push(right);
        self.tasks.push(Task::ChainStep(id, index + 1));
        self.tasks.push(Task::Eval(operands[index + 1]));
    }

    /// Dot access, indexing and `get` give the same bound function.
    /// A computed scalar needs neither a pending bind nor a receiver.
    fn read_field(&mut self, object: Object, index: usize, bind: bool, span: Span) {
        let field = &object.fields()[index];
        if !bind {
            self.force_at(field, Some(span));
        } else if let Some(value) = field.computed() {
            self.values.push(value.clone());
            self.bind_receiver(|| Lazy::done(Value::Object(object)));
        } else {
            let field = field.clone();
            self.tasks.push(Task::BindField(object));
            self.force_at(&field, Some(span));
        }
    }

    fn bind_receiver(&mut self, receiver: impl FnOnce() -> Lazy) {
        if let Value::Function(function) = self.values.last_mut().expect("a value was computed")
            && let Some(bound) = function.bind(&receiver())
        {
            *function = bound;
        }
    }

    fn pop(&mut self) -> Value {
        self.values.pop().expect("an operand was computed")
    }

    fn apply(&mut self, id: NodeId) -> Result<Value, EvalError> {
        let program = self.program;
        let code = self.code();
        let node = code.node(id);
        let fail = |kind: ArithError, at: NodeId| EvalError::new(kind.into(), code.node(at).span);
        match &node.kind {
            NodeKind::Const(_)
            | NodeKind::And(..)
            | NodeKind::Or(..)
            | NodeKind::If { .. }
            | NodeKind::Match { .. }
            | NodeKind::Loop(_)
            | NodeKind::Unreachable
            | NodeKind::Chain(..)
            | NodeKind::Load(_)
            | NodeKind::Global(_)
            | NodeKind::Bind(..)
            | NodeKind::KeepOwn(_)
            | NodeKind::Fail(_)
            | NodeKind::Try(_)
            | NodeKind::Parallel { .. }
            | NodeKind::Defer { .. }
            | NodeKind::EndDefers { .. }
            | NodeKind::Field(..)
            | NodeKind::FieldNamed { .. }
            | NodeKind::Definition { .. }
            | NodeKind::Call { .. }
            | NodeKind::CallInPlace { .. }
            | NodeKind::Index(Sequence::List, ..)
            | NodeKind::Compare(_, CmpKind::Deep, ..)
            | NodeKind::Lookup { .. }
            | NodeKind::SpreadItems(_)
            | NodeKind::TestType { .. }
            | NodeKind::Contains {
                kind: ContainsKind::Item,
                ..
            }
            | NodeKind::EqualBy { .. }
            | NodeKind::ShowBy { .. }
            | NodeKind::KeyBy { .. }
            | NodeKind::Gather { .. }
            | NodeKind::Operation { .. } => {
                unreachable!("evaluated without `Apply`")
            }
            NodeKind::Diverge(_) => {
                unreachable!("the checker guarantees that an operand never gives a value")
            }
            NodeKind::Report(report) => {
                let shown: Vec<String> = self
                    .values
                    .split_off(self.values.len() - report.shown.len())
                    .into_iter()
                    .map(string)
                    .map(|text| text.to_string())
                    .collect();
                let message = report.message.map(|_| string(self.pop()));
                Ok(Value::String(
                    crate::report::report(
                        &report.condition,
                        &report.texts,
                        &shown,
                        report.compares,
                        message.as_deref(),
                    )
                    .into(),
                ))
            }
            // The guards' values are not used.
            NodeKind::Guarded(nodes) => {
                let value = self.pop();
                self.values.truncate(self.values.len() - (nodes.len() - 1));
                Ok(value)
            }
            NodeKind::List(list) => {
                let spreads = self
                    .values
                    .split_off(self.values.len() - list.spreads.len());
                let spread_list = |spread: u32| {
                    let Value::List(spread) = spreads[spread as usize].plain_ref() else {
                        unreachable!("the checker guarantees that spreads are lists");
                    };
                    spread
                };
                let env = self.env();
                // A literal's length is known unless a spread's is not: then
                // the items after that spread are joined by a rest.
                if list.items.iter().any(|source| {
                    matches!(*source, ListSource::Spread(spread) if spread_list(spread).rest().is_some())
                }) {
                    let mut parts: Vec<List> = Vec::new();
                    let mut items: Vec<Lazy> = Vec::new();
                    for source in &list.items {
                        match *source {
                            ListSource::Slot(slot) => items.push(env.slot(program, slot).clone()),
                            ListSource::Spread(spread) => {
                                parts.push(List::new(std::mem::take(&mut items)));
                                parts.push(spread_list(spread).clone());
                            }
                        }
                    }
                    parts.push(List::new(items));
                    return Ok(Value::List(lists::joined_parts(self, parts, node.span)));
                }
                let mut items = Vec::with_capacity(list.items.len());
                for source in &list.items {
                    match *source {
                        ListSource::Slot(slot) => items.push(env.slot(program, slot).clone()),
                        ListSource::Spread(spread) => {
                            items.extend(spread_list(spread).known().iter().cloned());
                        }
                    }
                }
                Ok(Value::List(List::new(items)))
            }
            &NodeKind::Range {
                start,
                end,
                inclusive,
            } => {
                let end = end.map(|_| int(self.pop()));
                let start = start.map(|_| int(self.pop()));
                Ok(Value::Range(Range {
                    start,
                    end,
                    inclusive,
                }))
            }
            &NodeKind::Index(Sequence::String, source, index_node) => {
                let index = int(self.pop());
                let text = string(self.pop());
                let cursor = self.text_cursor(source, &text);
                match position(&index, cursor.len) {
                    Some(at) => Ok(Value::String(cursor.slice(text, at, at + 1))),
                    None => Err(EvalError::new(
                        ErrorKind::IndexOutOfRange {
                            index,
                            sequence: Sequence::String,
                            len: cursor.len,
                        },
                        code.node(index_node).span,
                    )),
                }
            }
            &NodeKind::Slice(sequence, source, range_node) => {
                let range = self.pop().into_range();
                let base = self.pop().plain();
                if range.by() != &Int::ONE {
                    return self.stepped_slice(
                        sequence,
                        source,
                        base,
                        range,
                        code.node(range_node).span,
                    );
                }
                // A list whose length is not known has been reached as far
                // as the slice takes: see `apply_waits`.
                if let Value::List(list) = &base
                    && list.len().is_none()
                {
                    let start = range.bounds.start.as_ref().map_or(Some(0), |start| {
                        start.to_i64().and_then(|start| usize::try_from(start).ok())
                    });
                    let start = start.expect("a bound from the end reaches the end");
                    return Ok(Value::List(match &range.bounds.end {
                        None => lists::items_from(list, start),
                        Some(end) => {
                            let end = end
                                .to_i64()
                                .and_then(|end| usize::try_from(end).ok())
                                .expect("a bound from the end reaches the end");
                            list.reached_slice(start, end + usize::from(range.bounds.inclusive))
                        }
                    }));
                }
                let bounds = |len| {
                    slice_bounds(&range.bounds, len).ok_or_else(|| {
                        EvalError::new(
                            ErrorKind::SliceOutOfRange {
                                range: Box::new(range),
                                sequence,
                                len,
                            },
                            code.node(range_node).span,
                        )
                    })
                };
                Ok(match base {
                    Value::List(list) => {
                        let (from, to) = bounds(list.len().expect("checked above"))?;
                        Value::List(list.slice(from, to))
                    }
                    Value::String(text) => {
                        let cursor = self.text_cursor(source, &text);
                        let (from, to) = bounds(cursor.len)?;
                        Value::String(cursor.slice(text, from, to))
                    }
                    _ => unreachable!("the checker guarantees a list or a string"),
                })
            }
            // Only the fields the object's type lists, each function bound
            // to the object it was taken from, as a conversion binds it.
            NodeKind::View { filter, .. } => {
                let value = self.pop();
                let Value::Object(object) = value.plain_ref() else {
                    unreachable!("the checker guarantees an object");
                };
                let names = object.shape().fields();
                let keeps = view_filter(program, filter, names.len());
                if object.shape().kept_whole(filter, &keeps) {
                    return Ok(value);
                }
                let original = Lazy::done(Value::Object(object.clone()));
                let (names, fields): (Vec<FieldName>, Vec<Lazy>) = names
                    .iter()
                    .zip(object.fields())
                    .filter(|(name, _)| keeps(&name.key))
                    .map(|(name, field)| {
                        let bound = Lazy::bind(
                            field.clone(),
                            original.clone(),
                            node.span,
                            self.context.clone(),
                        );
                        (name.clone(), bound)
                    })
                    .unzip();
                Ok(Value::Object(Object::new(
                    Arc::new(Shape::new(names)),
                    fields.into_boxed_slice(),
                )))
            }
            NodeKind::Contains {
                kind, negate, keys, ..
            } => {
                let (kind, negate) = (*kind, *negate);
                let haystack = self.pop().plain();
                let needle = self.pop();
                let found = match (kind, &haystack) {
                    (ContainsKind::Substring, Value::String(text)) => {
                        text.contains(&*string(needle))
                    }
                    // Only a key the object's type lists, as a read finds.
                    (ContainsKind::Key, Value::Object(object)) => {
                        let key = Key::from_value(needle);
                        object.shape().position(&key).is_some()
                            && keys
                                .as_ref()
                                .is_none_or(|keys| finds(self.program, keys, &key))
                    }
                    _ => unreachable!("the checker guarantees what `in` looks in"),
                };
                Ok(Value::Bool(found != negate))
            }
            &NodeKind::HasLength { len, .. } => {
                let Value::List(list) = self.pop().plain() else {
                    unreachable!("the checker guarantees a list");
                };
                // Reached as far as position `len`: a list whose end is not
                // found there has an item there, so is longer.
                Ok(Value::Bool(list.len() == Some(len)))
            }
            &NodeKind::CheckLength { count, rest, .. } => {
                let Value::List(list) = self.pop().plain() else {
                    unreachable!("the checker guarantees a list");
                };
                // Reached as far as the pattern needs, or to the end if an
                // exact pattern is too short for it: see `apply_waits`.
                let fits = match list.len() {
                    Some(len) if rest => len >= count,
                    Some(len) => len == count,
                    None => rest,
                };
                if fits {
                    Ok(Value::List(list))
                } else {
                    Err(EvalError::new(
                        ErrorKind::PatternLength {
                            wanted: count,
                            rest,
                            len: list
                                .len()
                                .expect("a pattern that does not fit reaches the end"),
                        },
                        node.span,
                    ))
                }
            }
            NodeKind::Is(tests, _) => {
                let value = self.pop();
                Ok(Value::Bool(
                    tests.iter().any(|test| passes(program, test, &value)),
                ))
            }
            NodeKind::OutermostIs(tests, _) => {
                let value = self.pop();
                Ok(Value::Bool(match value.marks().next() {
                    None => true,
                    Some(mark) => tests.iter().any(|test| match test {
                        TypeTest::Mark(id) => mark.id == *id,
                        TypeTest::Family(family) => matches!(
                            &mark.id,
                            crate::value::MarkId::Member { family: of, .. } if of == family
                        ),
                        _ => false,
                    }),
                }))
            }
            NodeKind::Object(object) => {
                let keys = self.values.split_off(self.values.len() - object.keys.len());
                let spread_values = self
                    .values
                    .split_off(self.values.len() - object.spreads.len());
                let spreads: Vec<Object> = spread_values
                    .into_iter()
                    .map(|value| match value.plain() {
                        Value::Object(object) => object,
                        _ => unreachable!("the checker guarantees that spreads are objects"),
                    })
                    .collect();
                let env = self.env();
                let names = object.shape.fields();
                let fields: Vec<Lazy> = object
                    .fields
                    .iter()
                    .zip(names)
                    .map(|(source, name)| match *source {
                        // By key: an object of the spread's type can hold
                        // its fields in another order.
                        FieldSource::Spread { spread, field } => {
                            let spread = &spreads[spread as usize];
                            let index = field_index(spread, &name.key, field)
                                .expect("the checker guarantees the field");
                            spread.fields()[index].clone()
                        }
                        FieldSource::Slot(slot) => env.slot(program, slot).clone(),
                    })
                    .collect();
                if object.dynamic.is_empty() {
                    let definitions = object_definitions(object, &spreads, env, program);
                    return Ok(Value::Object(
                        Object::new(object.shape.clone(), fields.into_boxed_slice())
                            .with_definitions(definitions),
                    ));
                }
                // The fields in order: each replaces one with the same key
                // before it, unless both are declared in the block.
                let mut made = Gathered::default();
                // Whether each field made is declared in the block.
                let mut declared_made: Vec<bool> = Vec::new();
                let mut put = |name: FieldName, value: Lazy, declared: bool, at: Option<NodeId>| {
                    let before = made.position(&name.key);
                    if let (Some(at), Some(before)) = (at, before)
                        && declared_made[before]
                    {
                        return Err(EvalError::new(
                            ErrorKind::DuplicateKey {
                                key: name.written.clone(),
                            },
                            code.node(at).span,
                        ));
                    }
                    match made.put(name, value) {
                        Some(position) => declared_made[position] |= declared,
                        None => declared_made.push(declared),
                    }
                    Ok(())
                };
                let mut dynamic = object.dynamic.iter().peekable();
                let declared_fields = object
                    .fields
                    .iter()
                    .map(|source| matches!(source, FieldSource::Slot(_)));
                let mut statics = names.iter().zip(fields).zip(declared_fields).enumerate();
                loop {
                    let next = statics.next();
                    let position = next.as_ref().map_or(usize::MAX, |(position, _)| *position);
                    while let Some(item) = dynamic.next_if(|item| {
                        let (Dynamic::Spread { before, .. } | Dynamic::Entry { before, .. }) = item;
                        *before as usize <= position
                    }) {
                        match *item {
                            Dynamic::Spread { spread, .. } => {
                                let spread = &spreads[spread as usize];
                                let fields = spread.shape().fields().iter().zip(spread.fields());
                                for (name, value) in fields {
                                    put(name.clone(), value.clone(), false, None)?;
                                }
                            }
                            Dynamic::Entry { key, value, .. } => {
                                let name =
                                    FieldName::keyed(Key::from_value(keys[key as usize].clone()));
                                put(
                                    name,
                                    env.slot(program, value).clone(),
                                    true,
                                    Some(object.keys[key as usize]),
                                )?;
                            }
                        }
                    }
                    let Some((_, ((name, value), declared))) = next else {
                        break;
                    };
                    put(name.clone(), value, declared, None)?;
                }
                let definitions = object_definitions(object, &spreads, env, program);
                Ok(Value::Object(made.finish().with_definitions(definitions)))
            }
            NodeKind::Closure {
                body,
                up,
                name,
                this,
            } => {
                let env = self.env();
                let outer = code
                    .body(*body)
                    .outer_captures()
                    .iter()
                    .map(|slot| {
                        env.slot(
                            program,
                            SlotRef {
                                up: slot.up + up,
                                slot: slot.slot,
                            },
                        )
                        .clone()
                    })
                    .collect();
                let this = this.map(|slot| env.slot(program, slot).clone());
                let method = code.body(*body).is_method();
                Ok(Value::Function(Function::new(
                    name.clone(),
                    (env.fragment, *body),
                    outer,
                    this,
                    method,
                )))
            }
            NodeKind::Coerce(_, coercion) => {
                let value = self.pop();
                convert(program, coercion, value, node.span, &self.context)
            }
            NodeKind::TypeUnion(..) => {
                let (Value::Type(right), Value::Type(left)) = (self.pop(), self.pop()) else {
                    unreachable!("the checker guarantees types");
                };
                Ok(Value::Type(Arc::new(RtType::union([
                    (*left).clone(),
                    (*right).clone(),
                ]))))
            }
            NodeKind::Mark(_, mark) => {
                let value = self.pop();
                Ok(Value::Marked(Arc::new(Marked::new(
                    (**mark).clone(),
                    value,
                    None,
                ))))
            }
            &NodeKind::Throw(_, cause) => {
                let cause = cause.map(|cause| {
                    let value = self.pop();
                    Arc::new(thrown(value, code.node(cause).span))
                });
                let error = self.pop();
                let mut error = thrown(error, node.span);
                // An error thrown from another keeps its own trace; it is
                // given the cause if it has none.
                if cause.is_some() {
                    error.cause = cause;
                }
                Err(error)
            }
            NodeKind::Abort(_) => {
                let reason = self.pop();
                let error = match reason {
                    Value::String(text) => {
                        EvalError::new(ErrorKind::Aborted(Some(text)), node.span)
                    }
                    reason => {
                        let mut error = EvalError::new(ErrorKind::Aborted(None), node.span);
                        error.error = Some(Box::new(reason));
                        error
                    }
                };
                Err(error)
            }
            NodeKind::Specialize { body, .. } => {
                let Value::Function(function) = self.pop().plain() else {
                    unreachable!("the checker guarantees a function");
                };
                Ok(Value::Function(function.with_body(*body)))
            }
            NodeKind::Not(_) => Ok(Value::Bool(!boolean(self.pop()))),
            NodeKind::Builtin(
                builtin @ (crate::Builtin::InspectName
                | crate::Builtin::InspectFields
                | crate::Builtin::InspectMembers
                | crate::Builtin::InspectPayload),
                _,
            ) => {
                let value = self.pop();
                Ok(self.inspect_type(*builtin, value))
            }
            NodeKind::BuiltinMany(crate::Builtin::TomlRead, _) => {
                let instant = self.pop();
                let text = self.pop();
                Ok(crate::builtin::toml::read(program, &text, &instant))
            }
            NodeKind::BuiltinMany(crate::Builtin::InspectImplements, _) => {
                let (trait_ty, ty) = (self.pop(), self.pop());
                Ok(self.inspect_implements(ty, trait_ty))
            }
            NodeKind::BuiltinMany(crate::Builtin::InspectProperty, _) => {
                let (property, function) = (self.pop(), self.pop());
                self.inspect_property(function, property, node.span)
            }
            NodeKind::BuiltinMany(crate::Builtin::InspectIdentical, _) => {
                let (b, a) = (self.pop(), self.pop());
                Ok(Value::Bool(self.identical(a, b)))
            }
            NodeKind::Builtin(builtin, _) if builtin.inspects_callable() => {
                let Value::Function(function) = self.pop().plain() else {
                    unreachable!("only callables fit Callable")
                };
                Ok(self.inspect_callable(*builtin, &function))
            }
            NodeKind::Builtin(crate::Builtin::StringLength, _) => {
                let value = self.pop();
                let Value::String(text) = value.plain_ref() else {
                    unreachable!("the checker guarantees a string");
                };
                let len = self.text.measure(text);
                Ok(Value::from(i64::try_from(len).expect("lengths fit an Int")))
            }
            NodeKind::Builtin(builtin, _) if builtin.is_run_by_machine() => {
                Ok(self.list_primitive(*builtin, 1, node.span))
            }
            NodeKind::BuiltinMany(builtin, arguments) if builtin.is_run_by_machine() => {
                Ok(self.list_primitive(*builtin, arguments.len(), node.span))
            }
            NodeKind::Builtin(builtin, _) => builtin
                .run(&[self.pop()])
                .map_err(|kind| EvalError::new(kind, node.span)),
            NodeKind::BuiltinMany(builtin, arguments) => {
                let first = self.values.len() - arguments.len();
                let result = builtin.run(&self.values[first..]);
                self.values.truncate(first);
                result.map_err(|kind| EvalError::new(kind, node.span))
            }
            // An `Int | Float` is negated as whichever it is.
            NodeKind::Neg(_, _) => Ok(match self.pop().plain() {
                Value::Int(value) => Value::Int(value.neg()),
                Value::Float(value) => Value::Float(value.neg()),
                _ => unreachable!("the checker guarantees a number"),
            }),
            NodeKind::IntToFloat(_) => {
                let value = int(self.pop()).to_f64().map_err(|kind| fail(kind, id))?;
                Ok(Value::Float(
                    Float::new(value).expect("conversion gives a finite float"),
                ))
            }
            &NodeKind::Arith(op, kind, _, rhs) => {
                let right = self.pop();
                let left = self.pop();
                arith(op, kind, left, right).map_err(|error| arithmetic_error(code, error, id, rhs))
            }
            &NodeKind::Compare(op, kind, _, _) => {
                let right = self.pop();
                let left = self.pop();
                Ok(Value::Bool(compare(op, kind, &left, &right)))
            }
            NodeKind::Interpolate { texts, values } => {
                let start = self.values.len() - values.len();
                let text = Value::interpolate(texts, &self.values[start..]);
                self.values.truncate(start);
                Ok(Value::String(text))
            }
            NodeKind::Join(JoinKind::String, ..) => {
                let right = string(self.pop());
                let left = string(self.pop());
                Ok(Value::String(if left.is_empty() {
                    right
                } else if right.is_empty() {
                    left
                } else {
                    let mut text = text::buffer(left.len().checked_add(right.len()), node.span)?;
                    text.push_str(&left);
                    text.push_str(&right);
                    text.into()
                }))
            }
            NodeKind::Join(JoinKind::List, ..) => {
                let (Value::List(right), Value::List(left)) =
                    (self.pop().plain(), self.pop().plain())
                else {
                    unreachable!("the checker guarantees lists");
                };
                Ok(Value::List(self.join(&left, &right, node.span)))
            }
        }
    }
}

/// A run stops when its machine is let go, however it ends, so that the
/// graph never waits for a run that has stopped.
impl Drop for Machine<'_> {
    fn drop(&mut self) {
        self.graph.stop_run(self.run);
    }
}

/// Cutting a strand at the values it is computing, and taking the work up
/// again, before anything waits: the check that a strand's work can be
/// divided at each [`Task::Fill`] and joined again without changing what
/// it computes. See [`Machine::cut_and_rejoin`].
#[cfg(feature = "cut-check")]
pub(crate) mod cut {
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// How tall a strand's task stack may be for it to be cut each time a
    /// value's computation begins: cutting moves every task, so cutting so
    /// often a strand as tall as the deepest tests' would take too long.
    pub(super) const MAX_TASKS: usize = 2_000;

    /// How many tasks a cut of a taller strand may move, over the values
    /// begun since the last cut: such a strand is cut once that many values
    /// have begun since the last cut as its height is this many times.
    pub(super) const TALL_MOVES: usize = 200;

    /// Counts, over every evaluation in this process.
    pub(super) static EVALUATIONS: AtomicUsize = AtomicUsize::new(0);
    pub(super) static CUTS: AtomicUsize = AtomicUsize::new(0);
    pub(super) static PIECES: AtomicUsize = AtomicUsize::new(0);
    pub(super) static TOO_TALL: AtomicUsize = AtomicUsize::new(0);
    pub(super) static TALL_CUTS: AtomicUsize = AtomicUsize::new(0);
    pub(super) static TALLEST: AtomicUsize = AtomicUsize::new(0);
    pub(super) static HANDED: AtomicUsize = AtomicUsize::new(0);
    pub(super) static HANDED_TO_THREADS: AtomicUsize = AtomicUsize::new(0);
    pub(super) static HELPED: AtomicUsize = AtomicUsize::new(0);

    pub(super) fn count(counter: &AtomicUsize, by: usize) {
        counter.fetch_add(by, Ordering::Relaxed);
    }

    /// How many evaluations were compared; how many times a strand was
    /// cut, and how many pieces of work were set aside and taken up; how
    /// many times a strand taller than [`MAX_TASKS`] was not cut, how many
    /// times one was, and how tall the tallest cut was; and how many times
    /// a piece was taken up by another strand, and of those how many on
    /// another thread; and how many values a strand will need were computed
    /// first on a strand of their own.
    pub fn counts() -> [usize; 9] {
        [
            &EVALUATIONS,
            &CUTS,
            &PIECES,
            &TOO_TALL,
            &TALL_CUTS,
            &TALLEST,
            &HANDED,
            &HANDED_TO_THREADS,
            &HELPED,
        ]
        .map(|counter| counter.load(Ordering::Relaxed))
    }

    /// Runs `evaluate` twice, without cutting and with, and panics unless
    /// both give the same outcome, as `same` compares them. Gives the
    /// first.
    pub(crate) fn compare<T>(
        evaluate: impl Fn(bool) -> T,
        same: impl Fn(&T, &T) -> bool,
        shown: impl Fn(&T) -> String,
    ) -> T {
        let plain = evaluate(false);
        let cut = evaluate(true);
        assert!(
            same(&plain, &cut),
            "cutting and taking work up changed an outcome:\nplain: {}\ncut:   {}",
            shown(&plain),
            shown(&cut)
        );
        count(&EVALUATIONS, 1);
        if std::env::var_os("GCSL2_CUT_CHECK_COUNTS").is_some() {
            eprintln!("cut-check counts {:?}", counts());
        }
        plain
    }
}

#[cfg(feature = "cut-check")]
impl Machine<'_> {
    /// Cuts the strand at every value it is computing, from the top, and
    /// takes the work up again: as a strand that waits is cut, and its work
    /// taken up by whatever needs it next, but with nothing to wait for, so
    /// that the work is taken up at once. See [`Machine::cut`].
    ///
    /// A strand taller than [`cut::MAX_TASKS`] is cut less often, so that
    /// the tasks moved for each value begun stay at most
    /// [`cut::TALL_MOVES`]. Every third cut of more than one piece, while
    /// fewer than half the calls allowed are under way, a piece in the
    /// middle is taken up by another strand, a run of its own, before this
    /// one takes up the rest: every sixteenth such, on another thread.
    fn cut_and_rejoin(&mut self) {
        let height = self.tasks.len();
        self.begun_since_cut += 1;
        if height > cut::MAX_TASKS {
            if self.begun_since_cut * cut::TALL_MOVES < height {
                cut::count(&cut::TOO_TALL, 1);
                return;
            }
            cut::count(&cut::TALL_CUTS, 1);
            cut::TALLEST.fetch_max(height, std::sync::atomic::Ordering::Relaxed);
        }
        self.begun_since_cut = 0;
        let calls = self.calls;
        // Every second cut, the values the strand will certainly need are
        // computed first, each on a strand of its own, as a run computes
        // them while its strand waits.
        self.helping += 1;
        let needed = if self.hands && self.helping.is_multiple_of(2) {
            self.needed()
        } else {
            Vec::new()
        };
        let inherited = if self.hands && (self.handed + 1).is_multiple_of(3) {
            let mut fills = self
                .tasks
                .iter()
                .enumerate()
                .filter(|(_, t)| matches!(t, Task::Fill { .. }));
            let middle = fills.clone().count() / 2;
            fills
                .nth(middle)
                .and_then(|(at, _)| self.scoped_line(&self.tasks[..at]).cloned())
        } else {
            None
        };
        let cut = self.cut();
        self.help(needed);
        if cut.is_empty() {
            return;
        }
        cut::count(&cut::CUTS, 1);
        cut::count(&cut::PIECES, cut.len());
        if !self.hands || cut.len() < 2 || calls >= MAX_CALL_DEPTH / 2 {
            return;
        }
        self.handed += 1;
        if !self.handed.is_multiple_of(3) {
            return;
        }
        // The middle piece, and those above it, which its top task takes
        // up, are finished by another strand; this one, taking up the
        // pieces below, finds the middle value computed, or failed. The
        // other strand needs it for what this one did, so that a failure it
        // records has the trace this one's would.
        let (middle, need, step) = cut[cut.len() / 2].clone();
        let strand = Strand {
            tasks: vec![Task::Resume(middle, need, step)],
            ..Strand::empty()
        };
        let graph = self.graph;
        let line = self.line.clone();
        let profile = self.profile.as_deref_mut();
        let other = move || {
            // It cuts as this one does, but hands nothing on, which would
            // nest the strands on this thread's stack. Its ordered calls are
            // this run's, so it numbers them on this run's line. One that
            // stops, waiting for a host, leaves its work in the values, as
            // a run's helpers do, for this strand to take up.
            let mut machine = Machine::resume(graph, strand, line, true).profiling(profile);
            machine.inherited_line = inherited;
            machine.hands = false;
            drop(machine.run_until_stopped());
        };
        if self.handed.is_multiple_of(48) {
            // Lazy values made and freed on the other thread are counted
            // as this thread's, as the memory tests count them.
            #[cfg(any(test, feature = "count-cells"))]
            {
                let counted = move || {
                    let before = crate::lazy::count::live();
                    other();
                    crate::lazy::count::take_since(before)
                };
                let taken = std::thread::scope(|scope| scope.spawn(counted).join().unwrap());
                crate::lazy::count::give(taken);
            }
            #[cfg(not(any(test, feature = "count-cells")))]
            std::thread::scope(|scope| scope.spawn(other).join().unwrap());
            cut::count(&cut::HANDED_TO_THREADS, 1);
        } else {
            other();
        }
        cut::count(&cut::HANDED, 1);
    }

    /// Computes each of `needed` on a strand of its own, after this one
    /// was cut, as [`crate::Run`] does, and lets the strand go: what it
    /// computes, or fails, stays in the values, where this strand finds it.
    fn help(&mut self, needed: Vec<Needed>) {
        let mut begun = std::collections::HashSet::new();
        for wanted in needed {
            if (wanted.prepare == Need::Look && wanted.lazy.computed().is_some())
                || !begun.insert((wanted.lazy.address(), wanted.prepare))
            {
                continue;
            }
            // It cuts as this one does, but hands nothing on and helps no
            // further, which would nest the strands on this thread's stack.
            // One that stops, waiting for a host, leaves its work in the
            // values, as a run's helpers do.
            let mut machine = Machine::needing(self.graph, wanted, self.line.clone())
                .profiling(self.profile.as_deref_mut());
            machine.cutting = true;
            machine.hands = false;
            drop(machine.run_until_stopped());
            cut::count(&cut::HELPED, 1);
        }
    }
}

impl Machine<'_> {
    /// Cuts the strand at every value it is computing, from the top, and
    /// returns those values, the lowest first, each with the place that
    /// needed it.
    ///
    /// The work above each [`Task::Fill`], up to the next, is that value's
    /// piece. Each is set aside in its value, with its values and
    /// environments, the calls under way in it, and the context it runs
    /// in, and with a task on top that needs the value above it; the
    /// strand is left with what is below the lowest, and a task that needs
    /// the lowest value. That task takes the lowest value's piece up, whose
    /// top task takes up the next, and so on, so the pieces join again in
    /// the order they were cut. The topmost piece keeps the task on its top
    /// as it was.
    fn cut(&mut self) -> Vec<Cut> {
        let cut = self.set_aside(0);
        if let Some((lazy, need, step)) = cut.first() {
            self.tasks.push(Task::Resume(lazy.clone(), *need, *step));
        }
        cut
    }

    /// Cuts the strand at every value it is computing whose [`Task::Fill`]
    /// is at `from` or above, as [`Machine::cut`] does, and returns those
    /// values, the lowest first, each with the place that needed it and
    /// whether as a step; but leaves the strand with no task that needs the
    /// lowest.
    fn set_aside(&mut self, from: usize) -> Vec<Cut> {
        let fills: Vec<usize> = self.tasks[from..]
            .iter()
            .enumerate()
            .filter(|(_, task)| matches!(task, Task::Fill { .. }))
            .map(|(at, _)| from + at)
            .collect();
        if fills.is_empty() {
            return Vec::new();
        }
        let mut cut = Vec::with_capacity(fills.len());
        // The value above the piece being cut, which the piece needs next,
        // and where the piece above it runs.
        let mut above: Option<Cut> = None;
        let mut context = self.context.clone();
        let mut entry = self.entry.clone();
        for at in fills.into_iter().rev() {
            let mut tasks = self.tasks.split_off(at + 1);
            let Some(Task::Fill {
                lazy,
                need,
                values,
                envs,
                step,
            }) = self.tasks.pop()
            else {
                unreachable!("found above");
            };
            let values = self.values.split_off(values as usize);
            let envs = self.envs.split_off(envs as usize);
            // Each call under way has its `Return` on the stack.
            let calls = tasks
                .iter()
                .filter(|task| matches!(task, Task::Return(_)))
                .count();
            self.calls -= calls;
            let base = (self.values.len(), self.envs.len(), self.calls);
            rebase(&mut tasks, base, false);
            if let Some((next, need, step)) = above.take() {
                tasks.push(Task::Resume(next, need, step));
            }
            let ends_entry = tasks.iter().any(|task| matches!(task, Task::EndEntry(_)));
            let work = Strand {
                tasks,
                values,
                envs,
                calls,
                context,
                entry: entry.clone(),
            };
            let waited = lazy.suspend(work, need);
            self.finished(waited);
            // The context the work below runs in is the one a `Restore`
            // put just below the value's `Fill` goes back to, if the value
            // was made in another; taking the value up puts a `Restore`
            // there again.
            context = match self.tasks.last() {
                Some(Task::Restore(_)) => {
                    let Some(Task::Restore(outer)) = self.tasks.pop() else {
                        unreachable!("looked at above");
                    };
                    outer
                }
                _ => lazy.context().clone(),
            };
            if ends_entry {
                entry = Weak::new();
            }
            if matches!(self.tasks.last(), Some(Task::RestoreEntry(_))) {
                let Some(Task::RestoreEntry(outer)) = self.tasks.pop() else {
                    unreachable!("looked at above");
                };
                entry = outer;
            }
            cut.push((lazy.clone(), need, step));
            above = Some((lazy, need, step));
        }
        self.context = context;
        self.entry = entry;
        cut.reverse();
        cut
    }

    /// Where the strand, which must wait for the pending result of an
    /// ordered call it has just issued, can run ahead of it: the
    /// [`Task::Fill`] of the step of a block it is in, if nothing is left
    /// to do between that step and the call but to give the call's result
    /// as the step's: so that no ordered call can be issued in that step
    /// after the ones the block issues after it, and the main line's
    /// numbers stay in the order the calls are written.
    fn step_waiting(&self) -> Option<usize> {
        // The environments of the code each task runs in.
        let mut envs = self.envs.len();
        for (at, task) in self.tasks.iter().enumerate().rev() {
            match task {
                Task::Fill { step: true, .. } => return Some(at),
                Task::Receive { .. }
                | Task::Received(..)
                | Task::Restore(_)
                | Task::RestoreEntry(_)
                | Task::Fill { .. } => {}
                Task::Leave | Task::Return(_) => envs = envs.checked_sub(1)?,
                // A block whose steps have run, giving its value.
                Task::Apply(id) => {
                    let fragment = self.envs.get(envs.checked_sub(1)?)?.fragment;
                    let node = self.program.fragment(fragment).node(*id);
                    if !matches!(node.kind, NodeKind::Guarded(_)) {
                        return None;
                    }
                }
                _ => return None,
            }
        }
        None
    }

    /// Runs ahead of the pending result of an ordered call just issued, in
    /// the step whose [`Task::Fill`] is at `at`: sets the step's work
    /// aside, in its value and those it is computing, gives the block a
    /// placeholder for the step's value, which it does not use, and adds
    /// the step to those the `try` that catches its failures waits for, or
    /// the run, if none does.
    fn run_ahead(&mut self, at: usize) {
        let top = self.entry.upgrade();
        let cut = self.set_aside(at);
        let (step, need, _) = cut.into_iter().next().expect("the step was cut");
        // The entry the step's own work is in, which differs from the
        // strand's at its top if a value between them was taken up from
        // work of another entry; unless another strand has taken the step
        // up since.
        let entry = match &*step.lock() {
            State::Suspended { work, .. } => work.entry.upgrade(),
            _ => top,
        };
        self.values.push(Value::None);
        match catcher(step.context()).and_then(|activation| activation.steps()) {
            Some(steps) => steps.push(step, need),
            None => {
                if let Some(entry) = entry {
                    entry.push(step, need);
                } else {
                    self.line.steps().push(step, need);
                }
            }
        }
    }

    fn scoped_line<'a>(&'a self, tasks: &'a [Task]) -> Option<&'a Arc<Line>> {
        if let Some(line) = tasks.iter().rev().find_map(|task| match task {
            Task::Branch(group) => Some(group.line()),
            Task::Deferred(cleanup) | Task::Cleaning(cleanup, _) => Some(&cleanup.line),
            _ => None,
        }) {
            return Some(line);
        }
        #[cfg(feature = "cut-check")]
        return self.inherited_line.as_ref();
        #[cfg(not(feature = "cut-check"))]
        None
    }

    /// The main line the ordered calls the strand issues now are numbered
    /// on: the entry's, while it computes the entry's work, whichever run
    /// it is a strand of; otherwise its run's.
    fn order_line(&self) -> &Arc<Line> {
        if let Some(line) = self.scoped_line(&self.tasks) {
            return line;
        }
        if self.entry.strong_count() > 0 {
            self.graph.entry_line()
        } else {
            &self.line
        }
    }

    /// The line on which `call` was found overtaken, if it was: its run's,
    /// or the entry's.
    fn overtaken_on(&self, call: CallId) -> Option<&Arc<Line>> {
        [&self.line, self.graph.entry_line()]
            .into_iter()
            .find(|line| line.overtook(call))
    }

    /// The steps set aside that the strand waits for, each with what waits
    /// for it: the run's, if the strand waits for its line, then those of
    /// the entry and of each `try` on its task stack, from the bottom; and,
    /// if `followed`, those of the work set aside that the strand found it
    /// waits for, as it stopped. The steps a `try` or the entry has taken
    /// to wait for are tasks of the strand by then, not listed here.
    fn awaited(&self, followed: bool) -> Vec<Awaited> {
        let mut awaiters = Vec::new();
        if self.awaits_line {
            awaiters.push(Awaiter::Run);
        }
        let mut on_strand: Vec<Awaiter> = marks(&self.tasks)
            .filter_map(|mark| match mark {
                Mark::Awaits(awaiter) => Some(awaiter),
                _ => None,
            })
            .collect();
        on_strand.reverse();
        awaiters.extend(on_strand);
        if followed {
            awaiters.extend(self.found.iter().filter_map(|mark| match mark {
                Mark::Awaits(awaiter) => Some(awaiter.clone()),
                _ => None,
            }));
        }
        let mut awaited = Vec::new();
        for awaiter in awaiters {
            let steps = match &awaiter {
                Awaiter::Run => self.line.steps().peek(),
                Awaiter::Entry(steps) => steps.peek(),
                Awaiter::Try(activation) => {
                    let Some(steps) = activation.steps() else {
                        continue;
                    };
                    steps.peek()
                }
            };
            awaited.extend(
                steps
                    .into_iter()
                    .map(|(step, need)| (step, need, awaiter.clone())),
            );
        }
        awaited
    }

    /// If the call `demand` waits for was overtaken by an earlier call's
    /// failure, the step set aside that holds the earlier call, the first
    /// that fails, as the strand waits for its steps, with what waits for
    /// it. Not found if the step is waited for on another strand: this
    /// strand then waits, and the strand it was cut from, once it takes
    /// this work up again, finds it.
    fn overtaken(&self, demand: &RawDemand) -> Option<Awaited> {
        let line = self.overtaken_on(demand.call)?;
        self.awaited(false)
            .into_iter()
            .find(|(step, ..)| self.fails(step, line))
    }

    /// Whether `step`, a step set aside, failed, or will fail once taken
    /// up: the end of what its work waits for is a failure a host gave for
    /// a call on `line`.
    fn fails(&self, step: &Lazy, line: &Arc<Line>) -> bool {
        let mut wait = Wait::Value(step.clone());
        loop {
            let lazy = match wait {
                Wait::Result {
                    pending,
                    line: Some(on),
                    ..
                } => {
                    return std::ptr::eq(on.as_ptr(), Arc::as_ptr(line))
                        && crate::operation::is_failure(pending.answer().as_ref());
                }
                Wait::Result { line: None, .. } => return false,
                Wait::Value(lazy) => lazy,
            };
            let state = lazy.lock();
            wait = match &*state {
                State::Failed(..) | State::Refused(_) => return true,
                State::Suspended { work, .. } => match waits_for(work) {
                    Some(next) => next,
                    None => return false,
                },
                _ => return false,
            };
        }
    }

    /// Adds to `demands` the call that each step set aside that the strand
    /// waits for waits for, if it is not given yet, and not there already.
    fn steps_waiting(&self, demands: &mut Vec<RawDemand>) {
        if !self.line.has_pending() && !self.graph.entry_line().has_pending() {
            return;
        }
        let mut demands = Demands::new(demands);
        for (step, need, _) in self.awaited(true) {
            let Err((call, settle, place, found)) = self.follow(Wait::Value(step), false) else {
                continue;
            };
            demands.add(call, || {
                let steps = found.iter().filter_map(Mark::step);
                let chain = chain_of(place, steps.chain(need.map(TraceStep::Value)));
                RawDemand {
                    call,
                    place,
                    chain,
                    settle,
                }
            });
        }
    }

    /// Where `awaiter` is on the strand's task stack: how many tasks there
    /// are up to it, the work above which waits for its steps. `None` if it
    /// is not on this strand.
    fn awaiter_at(&self, awaiter: &Awaiter) -> Option<usize> {
        let at = match awaiter {
            Awaiter::Run => return self.awaits_line.then_some(0),
            Awaiter::Entry(steps) => self.tasks.iter().rposition(
                |task| matches!(task, Task::EndEntry(entry) if Arc::ptr_eq(entry, steps)),
            ),
            Awaiter::Try(activation) => self.tasks.iter().rposition(|task| match task {
                Task::TryEnd(frame) => Arc::ptr_eq(&frame.activation, activation),
                Task::Unwinding(unwinding) => Arc::ptr_eq(&unwinding.frame.activation, activation),
                _ => false,
            }),
        };
        at.map(|at| at + 1)
    }

    /// Gives up the work above the first `at` tasks, which waits for a call
    /// that `error`, a step's failure, overtook. Each value it was computing
    /// fails with the error, as it is, since none of them can be computed:
    /// a host that keeps the order never answers the call. Each `try` in
    /// the work finishes without waiting for its steps, whose calls were
    /// issued after the step's, and were overtaken too.
    fn give_up(&mut self, at: usize, error: &EvalError, target: &Context) {
        while self.tasks.len() > at {
            match self.tasks.pop().expect("there are more than `at`") {
                Task::Fill { lazy, .. } => {
                    let waited = lazy.fail(&mut error.clone(), target, |_| {});
                    self.finished(waited);
                }
                Task::Leave => {
                    self.envs.pop();
                }
                Task::Return(_) => {
                    self.envs.pop();
                    self.calls -= 1;
                }
                Task::Restore(context) => self.context = context,
                Task::RestoreEntry(entry) => self.entry = entry,
                Task::Received(line, number) => {
                    if let Some(line) = line.upgrade() {
                        line.received(number, true);
                    }
                }
                Task::TryEnd(frame) => frame.activation.finish(),
                Task::Unwinding(unwinding) => unwinding.frame.activation.finish(),
                Task::EndEntry(entry) => {
                    drop(entry.take());
                    self.entry = Weak::new();
                }
                _ => {}
            }
        }
    }

    /// Takes up `work`, the work of the value whose computation has just
    /// begun on this strand, cut from another: on top of this strand's
    /// own work.
    fn take_up(&mut self, work: Strand) {
        let Strand {
            mut tasks,
            values,
            envs,
            calls,
            context,
            entry,
        } = work;
        rebase(
            &mut tasks,
            (self.values.len(), self.envs.len(), self.calls),
            true,
        );
        self.tasks.extend(tasks);
        self.values.extend(values);
        self.envs.extend(envs);
        self.calls += calls;
        self.context = context;
        self.entry = entry;
    }
}

/// Moves the heights of the stacks that `tasks` record, as `Fill` and a
/// `try` record them, by `(values, envs, calls)`: up if `up`, otherwise
/// down. Work cut from a strand records its heights from where it was
/// cut, and work taken up from where it is put.
fn rebase(tasks: &mut [Task], (values, envs, calls): (usize, usize, usize), up: bool) {
    let shift = |height: usize, by: usize| if up { height + by } else { height - by };
    for task in tasks {
        match task {
            Task::Fill {
                values: at_values,
                envs: at_envs,
                ..
            } => {
                *at_values = height(shift(*at_values as usize, values));
                *at_envs = height(shift(*at_envs as usize, envs));
            }
            Task::TryEnd(frame) => {
                frame.values = shift(frame.values, values);
                frame.envs = shift(frame.envs, envs);
                frame.calls = shift(frame.calls, calls);
            }
            Task::Unwinding(unwinding) => {
                let frame = &mut unwinding.frame;
                frame.values = shift(frame.values, values);
                frame.envs = shift(frame.envs, envs);
                frame.calls = shift(frame.calls, calls);
            }
            Task::Overtaking {
                values: at_values, ..
            } => *at_values = shift(*at_values, values),
            _ => {}
        }
    }
}

/// The inputs of a run of `function`'s body for a call that gives it
/// `args`: an argument for each of its first parameters, then the states
/// of its call-only parameters, if it has any. A method takes the value it
/// is bound to first. A function called through a callable type with fewer
/// parameters, as a call written in GCSL can, or as a builtin calls the
/// callable it was given, as a list's `map` does, takes the defaults of the
/// others, which come before the states: none of them is call-only itself.
fn call_inputs(
    program: &Program,
    function: &Function,
    mut args: impl ExactSizeIterator<Item = Option<Lazy>>,
) -> CallInputs {
    let body = program.body(function.body());
    if body.input_count() == 1 && !body.is_stateful() {
        match (body.is_method(), args.len()) {
            (false, 1) => return CallInputs::One(args.next().expect("one argument")),
            (true, 0) => return CallInputs::One(function.this().cloned()),
            _ => {}
        }
    }
    let mut inputs: Vec<Option<Lazy>> = Vec::with_capacity(body.input_count());
    if body.is_method() {
        inputs.push(function.this().cloned());
    }
    let count = args.len();
    inputs.extend(args);
    if let Some(shape) = body.shape() {
        let states = shape.params.iter().filter(|param| param.call_only).count();
        let given = count - states;
        if let Some(missing) = shape.params.len().checked_sub(given)
            && missing > 0
        {
            let at = usize::from(body.is_method()) + given;
            inputs.splice(at..at, std::iter::repeat_n(None, missing));
        }
    }
    CallInputs::Many(inputs)
}

/// Starts a run of `body`, a body of `fragment`, given `inputs` for its
/// first slots and `outer`, the values of the slots around it that its code
/// can read, as its outer captures list them. An input left out, `None`,
/// takes the value of its default slot, which is made before the slots
/// that can read it. Returns its slots, each pending one holding what its
/// initializer can read, and what its entry node can read. Its values are
/// made in `context`.
pub(crate) fn run(
    program: &Program,
    fragment: FragmentId,
    body: BodyId,
    inputs: Vec<Option<Lazy>>,
    outer: &[Lazy],
    context: &Context,
) -> (Box<[Lazy]>, Env) {
    let mut slots = Vec::new();
    let env = run_with_slots(
        program,
        fragment,
        body,
        inputs.into(),
        outer,
        context,
        &mut slots,
    );
    (slots.into_boxed_slice(), env)
}

/// Like [`run`], writing the slots into an empty, reusable buffer.
fn run_with_slots(
    program: &Program,
    fragment: FragmentId,
    body: BodyId,
    mut inputs: CallInputs,
    outer: &[Lazy],
    context: &Context,
    slots: &mut Vec<Lazy>,
) -> Env {
    let code = program.fragment(fragment).body(body);
    debug_assert_eq!(
        inputs.as_slice().len(),
        code.input_count(),
        "an input for each"
    );
    debug_assert!(slots.is_empty());
    slots.reserve_exact(code.slot_count());
    // An input left out holds a placeholder until its default is made.
    let mut missing: Vec<(usize, Slot)> = Vec::new();
    for (index, input) in inputs.take().enumerate() {
        match input {
            Some(input) => slots.push(input),
            None => {
                let default = code
                    .default_for(index)
                    .expect("the checker gives every input left out a default");
                missing.push((index, default));
                slots.push(Lazy::placeholder());
            }
        }
    }
    drop(inputs);
    initialize(program, fragment, body, slots, outer, context, &missing)
}

/// Fill the remaining slots of a body whose inputs have been supplied.
/// Loops can move their carried values directly into a reusable buffer.
fn initialize(
    program: &Program,
    fragment: FragmentId,
    body: BodyId,
    slots: &mut Vec<Lazy>,
    outer: &[Lazy],
    context: &Context,
    missing: &[(usize, Slot)],
) -> Env {
    let code = program.fragment(fragment).body(body);
    debug_assert_eq!(slots.len(), code.input_count());
    let outer_captures = code.outer_captures();
    for index in code.input_count()..code.slot_count() {
        let slot = Slot::new(index);
        let env = capture(code.captures(slot), slots, outer_captures, outer);
        let lazy = Lazy::pending(
            fragment,
            body,
            slot,
            env,
            context.clone(),
            code.slot_fails(slot),
        );
        for (input, _) in missing.iter().filter(|(_, default)| *default == slot) {
            slots[*input] = lazy.clone();
        }
        slots.push(lazy);
    }
    Env {
        fragment,
        body,
        code: Code::Entry,
        values: capture(code.entry_captures(), slots, outer_captures, outer),
    }
}

/// The height of a stack, as [`Task::Fill`] records it.
fn height(len: usize) -> u32 {
    u32::try_from(len).expect("a stack holds fewer than 2 ** 32 entries")
}

/// An object of two values, as a call in place gives: its result, then the
/// state it leaves.
fn pair(result: Lazy, state: Lazy) -> Value {
    let names: Vec<FieldName> = ["0", "1"]
        .into_iter()
        .map(|name| {
            let name: Arc<str> = name.into();
            FieldName::named(name.clone(), name)
        })
        .collect();
    Value::Object(Object::new(
        Arc::new(Shape::new(names)),
        vec![result, state].into_boxed_slice(),
    ))
}

/// `value` converted with `coercion`, which leaves a value it does not
/// apply to as it is. A failure is reported at `span`.
fn convert(
    program: &Program,
    coercion: &Coercion,
    value: Value,
    span: Span,
    context: &Context,
) -> Result<Value, EvalError> {
    // A value given a type it fits loses the mark of its own type, with the
    // fields it loses.
    let value = match (coercion, value) {
        (Coercion::UnlessMarked { tests, otherwise }, value) => {
            if keeps_mark(program, tests, &value) {
                return Ok(value);
            }
            return convert(program, otherwise, value, span, context);
        }
        (
            Coercion::Recursive(_)
            | Coercion::Projected { .. }
            | Coercion::Union(_)
            | Coercion::ByShape { .. },
            value,
        ) => value,
        (_, value) => value.plain(),
    };
    Ok(match (coercion, value) {
        // Unmarked above.
        (Coercion::Plain(inner), value) => match inner {
            Some(inner) => return convert(program, inner, value, span, context),
            None => value,
        },
        // Converting the value takes one step of the conversion; what it
        // holds is converted when it is first needed.
        (Coercion::Recursive(index) | Coercion::Projected { index, .. }, value) => {
            // A caller may already have projected this object to the
            // parameter's union with more information than the body has.
            if let Value::Object(object) = &value
                && object.converted() == Some(*index)
            {
                return Ok(value);
            }
            let plan = match coercion {
                Coercion::Projected { plan, .. } => plan.as_ref(),
                _ => program.coercion(*index),
            };
            return Ok(match convert(program, plan, value, span, context)? {
                Value::Object(object) => Value::Object(object.mark_converted(*index)),
                other => other,
            });
        }
        (Coercion::Float, Value::Int(value)) => {
            let value = value
                .to_f64()
                .map_err(|kind| EvalError::new(kind.into(), span))?;
            Value::Float(Float::new(value).expect("conversion gives a finite float"))
        }
        (Coercion::Arguments(plans), Value::Function(f))
            if program.body(f.body()).generic_inputs =>
        {
            Value::Function(f.with_inputs(plans))
        }
        (
            Coercion::Object {
                shape,
                fields,
                rests,
            },
            Value::Object(object),
        ) => {
            let mut lazies = Vec::with_capacity(fields.len());
            for (hint, (name, field)) in shape.fields().iter().zip(fields).enumerate() {
                let hint = u32::try_from(hint).expect("fewer than 2 ** 32 fields");
                // Two alternatives can have the same outer keys. A
                // nested projection may be the first place a missing
                // field is visible, when the field itself is needed.
                let Some(index) = field_index(&object, &name.key, hint) else {
                    let kind = ErrorKind::KeyNotFound {
                        key: name.key.written(),
                    };
                    return Err(EvalError::new(kind, span));
                };
                let lazy = object.fields()[index].clone();
                lazies.push(match field {
                    // A function in the object keeps reading the object
                    // it is taken from.
                    Some(field) if matches!(**field, Coercion::Method | Coercion::Arguments(_)) => {
                        let bound = Lazy::bind(
                            lazy,
                            Lazy::done(Value::Object(object.clone())),
                            span,
                            context.clone(),
                        );
                        if matches!(**field, Coercion::Arguments(_)) {
                            coerce(program, bound, field, span, context)
                        } else {
                            bound
                        }
                    }
                    Some(field) => coerce(program, lazy, field, span, context),
                    None => lazy,
                });
            }
            // Its definitions of other kinds keep reading the object they
            // are taken from, as its functions do.
            let definitions: Vec<(Arc<str>, Lazy)> = object
                .definitions()
                .iter()
                .map(|(key, lazy)| {
                    let bound = Lazy::bind(
                        lazy.clone(),
                        Lazy::done(Value::Object(object.clone())),
                        span,
                        context.clone(),
                    );
                    (key.clone(), bound)
                })
                .collect();
            if rests.is_empty() {
                return Ok(Value::Object(
                    Object::new(shape.clone(), lazies.into_boxed_slice())
                        .with_definitions(definitions),
                ));
            }
            // The other fields its type for them takes.
            let mut names = shape.fields().to_vec();
            for (name, lazy) in object.shape().fields().iter().zip(object.fields()) {
                if shape.position(&name.key).is_some() {
                    continue;
                }
                let value = name.key.to_value();
                let takes = |tests: &Option<Vec<TypeTest>>| {
                    tests
                        .as_ref()
                        .is_none_or(|tests| tests.iter().any(|test| passes(program, test, &value)))
                };
                let Some(rest) = rests
                    .iter()
                    .find(|rest| takes(&rest.keys) && takes(&rest.within))
                else {
                    continue;
                };
                names.push(name.clone());
                lazies.push(match &rest.coercion {
                    Some(coercion) => coerce(program, lazy.clone(), coercion, span, context),
                    None => lazy.clone(),
                });
            }
            Value::Object(
                Object::new(Arc::new(Shape::new(names)), lazies.into_boxed_slice())
                    .with_definitions(definitions),
            )
        }
        (Coercion::Keep(converted), Value::Object(object)) => {
            let fields: Vec<Lazy> = object
                .shape()
                .fields()
                .iter()
                .zip(object.fields())
                .map(|(name, lazy)| {
                    match converted
                        .iter()
                        .find(|(converted, _)| name.key.is(converted))
                    {
                        Some((_, coercion)) => {
                            coerce(program, lazy.clone(), coercion, span, context)
                        }
                        None => lazy.clone(),
                    }
                })
                .collect();
            Value::Object(
                Object::new(Arc::new(object.shape().clone()), fields.into_boxed_slice())
                    .with_definitions(object.definitions().to_vec()),
            )
        }
        // The items known are converted as they are, each when it is
        // needed, and the rest's as it is found.
        (Coercion::List(item), Value::List(list)) => Value::List(List::with_rest(
            list.known()
                .iter()
                .map(|lazy| coerce(program, lazy.clone(), item, span, context))
                .collect::<Vec<_>>(),
            list.rest()
                .map(|rest| lists::converted_rest(rest, item, span, context)),
        )),
        // A list converted to a tuple, or to a union with one, has its
        // length found first: see `Task::Convert`.
        (Coercion::Tuple(items), Value::List(list))
            if list
                .finished()
                .is_some_and(|known| known.len() == items.len()) =>
        {
            Value::List(List::new(
                list.finished()
                    .expect("checked above")
                    .iter()
                    .zip(items)
                    .map(|(lazy, item)| match item {
                        Some(item) => coerce(program, lazy.clone(), item, span, context),
                        None => lazy.clone(),
                    })
                    .collect::<Vec<_>>(),
            ))
        }
        (Coercion::ByShape { choices, fallback }, value) => {
            let plan = match value.plain_ref() {
                Value::Object(object) => choices
                    .iter()
                    .find(|(shape, _)| {
                        shape.fields().len() == object.fields().len()
                            && shape
                                .fields()
                                .iter()
                                .all(|field| object.shape().position(&field.key).is_some())
                    })
                    .map_or(fallback, |(_, plan)| plan),
                _ => fallback,
            };
            if let Some(plan) = plan {
                return convert(program, plan, value, span, context);
            }
            value
        }
        (Coercion::Union(members), value) => {
            // A member for a type that refers to itself is chosen by what it
            // converts to.
            let members: Vec<&Coercion> = members
                .iter()
                .map(|member| match member {
                    Coercion::Recursive(index) => program.coercion(*index),
                    member => member,
                })
                .collect();
            match choose_coercion(&members, &value) {
                Some(member) => return convert(program, member, value, span, context),
                None => value,
            }
        }
        (_, value) => value,
    })
}

/// `source`, converted with `coercion` when it is first needed, made in
/// `context`.
fn coerce(
    program: &Program,
    source: Lazy,
    coercion: &Arc<Coercion>,
    span: Span,
    context: &Context,
) -> Lazy {
    let fails = coercion.converts_to_float(Some(program));
    Lazy::coerce(source, coercion.clone(), span, context.clone(), fails)
}

/// The failure of throwing `error`, a member of `Error`, at `span`: the
/// failure it was thrown as before, if it was caught, which keeps its
/// trace, or a new one.
fn thrown(error: Value, span: Span) -> EvalError {
    if let Value::Marked(marked) = &error
        && let Some(thrown) = &marked.thrown
    {
        return (**thrown).clone();
    }
    EvalError {
        kind: ErrorKind::Thrown,
        span,
        error: Some(Box::new(error)),
        trace: Vec::new(),
        cause: None,
        secondary: None,
        argument_of: None,
    }
}

/// What needed the code at `place`, on a strand whose tasks are `tasks`
/// and whose work `below` says what needed: the steps a failure there
/// would have in its trace, as unwinding records them, innermost first.
fn chain(tasks: &[Task], below: &Below, place: Span) -> Vec<TraceStep> {
    chain_of(place, steps(tasks).chain(below.steps()))
}

/// The steps a failure at `place` would have in its trace, as unwinding
/// records them from `steps`, innermost first.
fn chain_of(place: Span, steps: impl IntoIterator<Item = TraceStep>) -> Vec<TraceStep> {
    let mut error = EvalError::new(ErrorKind::Thrown, place);
    for step in steps {
        if error.trace.len() >= MAX_TRACE {
            break;
        }
        record(&mut error, step);
    }
    error.trace
}

/// The steps of a trace that `tasks` hold, from the top, as [`marks`]
/// gives them.
fn steps(tasks: &[Task]) -> impl Iterator<Item = TraceStep> + '_ {
    tasks.iter().rev().filter_map(|task| match task {
        Task::Fill {
            need: Some(span), ..
        }
        | Task::Resume(_, Some(span), _) => Some(TraceStep::Value(*span)),
        Task::Return(span) => Some(TraceStep::Call(*span)),
        _ => None,
    })
}

/// What a piece of work cut from a strand waits for before it can go on:
/// the value its top task needs, or the result its top task receives.
/// `None` if it waits for nothing.
fn waits_for(work: &Strand) -> Option<Wait> {
    // The scheduler below a suspended branch can still advance another
    // branch. Following its first wait directly would serialize the group
    // when a different strand starts the branch above a cut.
    if work
        .tasks
        .iter()
        .any(|task| matches!(task, Task::Branch(_) | Task::Cleaning(_, Some(_))))
    {
        return None;
    }
    match work.tasks.last()? {
        Task::Resume(lazy, ..) => Some(Wait::Value(lazy.clone())),
        Task::Receive {
            call,
            pending,
            place,
            order,
            ..
        } => Some(Wait::Result {
            call: *call,
            pending: pending.clone(),
            place: *place,
            line: order.as_ref().map(|(line, _)| line.clone()),
        }),
        _ => None,
    }
}

/// Follows a chain of suspensions to an unsettled call, locking only one
/// value at a time. The visitor can stop early by returning false. The
/// last flag says whether the call is ordered, hence possibly overtaken.
fn follow_wait(
    mut wait: Wait,
    mut visit: impl FnMut(&Lazy, &Strand) -> bool,
) -> Option<(CallId, Arc<Settle>, Span, bool)> {
    loop {
        let lazy = match wait {
            Wait::Result {
                call,
                pending,
                place,
                line,
            } => {
                return (!pending.is_settled())
                    .then(|| (call, pending.settle().clone(), place, line.is_some()));
            }
            Wait::Value(lazy) => lazy,
        };
        if lazy.computed().is_some() {
            return None;
        }
        let state = lazy.lock();
        let State::Suspended { work, .. } = &*state else {
            return None;
        };
        if !visit(&lazy, work) {
            return None;
        }
        wait = waits_for(work)?;
    }
}

impl Needed {
    /// If a helper strand would only report one pending call, report it
    /// directly. An awaiter or a further need may reveal other calls, so
    /// leave those to the machine.
    pub(crate) fn waiting(
        &self,
        line: &Line,
        entry: &Line,
        steps: &mut Vec<TraceStep>,
    ) -> Option<RawDemand> {
        steps.clear();
        let (call, settle, place, ordered) =
            follow_wait(Wait::Value(self.lazy.clone()), |_, work| {
                // Pieces are reached outermost first. Reverse the steps in
                // each piece too, then read the whole trace backwards.
                for mark in marks(&work.tasks).rev() {
                    let Mark::Step(step) = mark else {
                        return false;
                    };
                    steps.push(step);
                }
                true
            })?;
        // As in Machine::force_at, work overtaken by an earlier failure
        // must be taken up again. The host may never answer that call.
        if ordered && (line.overtook(call) || entry.overtook(call)) {
            return None;
        }
        let steps = steps
            .iter()
            .copied()
            .rev()
            .chain(self.need.map(TraceStep::Value))
            .chain(self.below.steps());
        Some(RawDemand {
            call,
            settle,
            place,
            chain: chain_of(place, steps),
        })
    }
}

/// Where a chain of work waiting ends, when it ends at a result not
/// given: see [`Machine::follow`].
type FollowedTo = (CallId, Arc<Settle>, Span, Vec<Mark>);

/// What a piece of work cut from a strand waits for.
enum Wait {
    /// A value, which may itself wait.
    Value(Lazy),
    /// The result a host gives later for a call, written at `place`, and
    /// the line the call is issued on, if it is ordered.
    Result {
        call: CallId,
        pending: Pending,
        place: Span,
        line: Option<Weak<Line>>,
    },
}

/// Records `step` in `error`'s trace, unless the trace is full, or the
/// step is where the error is or holds the step before.
fn record(error: &mut EvalError, step: TraceStep) {
    let span = step.span();
    let before = error.trace.last().map_or(error.span, TraceStep::span);
    let holds = |outer: Span, inner: Span| {
        outer.file == inner.file && outer.range.contains_range(inner.range)
    };
    if error.trace.len() >= MAX_TRACE || holds(span, before) {
        return;
    }
    error.trace.push(step);
}

/// Which of a union's conversions applies to `value`, if any.
fn choose_coercion<'c>(members: &[&'c Coercion], value: &Value) -> Option<&'c Coercion> {
    let members = members.iter().copied();
    match value.plain_ref() {
        Value::Int(_) => members
            .clone()
            .find(|member| matches!(member, Coercion::Float)),
        Value::List(list) => members
            .clone()
            .find(|member| matches!(member, Coercion::Tuple(items) if Some(items.len()) == list.len()))
            .or_else(|| {
                members
                    .clone()
                    .find(|member| matches!(member, Coercion::List(_)))
            }),
        // The first of those with the most fields: reversed, since
        // `max_by_key` keeps the last.
        Value::Object(object) => members
            .rev()
            .filter(|member| match member {
                Coercion::Object { shape, .. } => shape
                    .fields()
                    .iter()
                    .all(|name| field_index(object, &name.key, 0).is_some()),
                _ => false,
            })
            .max_by_key(|member| match member {
                Coercion::Object { shape, .. } => shape.fields().len(),
                _ => 0,
            }),
        _ => None,
    }
}

/// Where the field `name` is in `object`, looking first at `hint`.
fn field_index(object: &Object, key: &Key, hint: u32) -> Option<usize> {
    let fields = object.shape().fields();
    let hint = hint as usize;
    if fields.get(hint).is_some_and(|field| field.key.same(key)) {
        return Some(hint);
    }
    object.shape().position(key)
}

/// The definitions of kinds other than `fn` the object `object` makes
/// holds, from the slots of the code that makes it, `env`, and from
/// `spreads`, in order: a later one replaces one with its key.
fn object_definitions(
    object: &crate::ir::ObjectNode,
    spreads: &[Object],
    env: &crate::lazy::Env,
    program: &Program,
) -> Vec<(Arc<str>, Lazy)> {
    let mut definitions: Vec<(Arc<str>, Lazy)> = Vec::new();
    for (key, source) in object.definitions() {
        let value = match *source {
            crate::ir::DefinitionSource::Slot(slot) => env.slot(program, slot).clone(),
            crate::ir::DefinitionSource::Spread(spread) => spreads[spread as usize]
                .definition(key)
                .expect("the checker guarantees the definition")
                .clone(),
        };
        match definitions.iter_mut().find(|(own, _)| own == key) {
            Some(entry) => entry.1 = value,
            None => definitions.push((key.clone(), value)),
        }
    }
    definitions
}

/// What a loop that pulls its items with `pull`, as `iterate` says, has to
/// iterate when it starts at `value`: a list, a range with both its ends,
/// or a string, without a mark, as one, without calling `pull` for each
/// item; a range or a string only when positions are not counted, which
/// they do not keep. Anything else, a value with a mark among them, whose
/// own `next` is found by it, and a stream, is pulled.
fn pulled_items(iterate: Iterate, value: Value, pull: Function) -> Items {
    let positions = matches!(iterate, Iterate::Pull { positions: true });
    if iterate == Iterate::Stream {
        return Items::Pull {
            state: Lazy::done(value),
            pull,
            positions,
            next: 0,
            stream: true,
        };
    }
    match value {
        Value::List(list) => Items::List {
            cursor: Cursor::new(&list),
            positions,
        },
        Value::Range(_) | Value::SteppedRange(_)
            if !positions
                && value
                    .range_parts()
                    .is_some_and(|(r, _)| r.start.is_some() && r.end.is_some()) =>
        {
            Items::Range(value.into_range())
        }
        Value::String(text) if !positions => Items::String { text, offset: 0 },
        value => Items::Pull {
            state: Lazy::done(value),
            pull,
            positions,
            next: 0,
            stream: false,
        },
    }
}

/// A narrowed view tests many fields against the same list. Build the
/// index only if the shape needs checking, and reuse it when projecting
/// a proper subset. Other keys still compare by the language's rules.
fn view_filter<'a>(
    program: &'a Program,
    filter: &'a KeyFilter,
    fields: usize,
) -> impl Fn(&Key) -> bool + 'a {
    let wide = fields >= 16 && filter.keys.len() >= 32 && filter.tests.is_empty();
    let names = std::cell::OnceCell::new();
    move |key| {
        if wide
            && let Some(index) = names.get_or_init(|| {
                filter
                    .keys
                    .iter()
                    .map(Key::as_name)
                    .collect::<Option<std::collections::HashSet<_>>>()
            })
        {
            return key.as_name().is_some_and(|name| index.contains(name));
        }
        finds(program, filter, key)
    }
}

/// Whether a read through a computed key, or a loop, finds `key`: whether
/// `filter` lets it through.
fn finds(program: &Program, filter: &KeyFilter, key: &Key) -> bool {
    filter.keys.iter().any(|listed| listed.same(key))
        || filter.tests.iter().any(|tests| match tests {
            None => true,
            Some(tests) => {
                let value = key.to_value();
                tests.iter().any(|test| passes(program, test, &value))
            }
        })
}

fn int(value: Value) -> Int {
    match value.plain() {
        Value::Int(value) => value,
        _ => unreachable!("the checker guarantees an integer"),
    }
}

fn boolean(value: Value) -> bool {
    match value.plain() {
        Value::Bool(value) => value,
        _ => unreachable!("the checker guarantees a boolean"),
    }
}

/// Where `index` is in a sequence of `len`, counting from the end if it
/// is negative; `None` if it is out of range.
pub(crate) fn position(index: &Int, len: usize) -> Option<usize> {
    let index = index.to_i64()?;
    let len = i64::try_from(len).ok()?;
    let at = if index < 0 { len + index } else { index };
    (0..len)
        .contains(&at)
        .then(|| usize::try_from(at).expect("checked above"))
}

/// The start and end, exclusive, of the part of a sequence of `len` that
/// `range` slices; `None` if it reaches past either end or ends before it
/// starts. Negative ends count from the end.
pub(crate) fn slice_bounds(range: &Range, len: usize) -> Option<(usize, usize)> {
    let len = i64::try_from(len).ok()?;
    let bound = |value: &Int| {
        let value = value.to_i64()?;
        Some(if value < 0 { len + value } else { value })
    };
    let start = match &range.start {
        Some(start) => bound(start)?,
        None => 0,
    };
    let end = match &range.end {
        Some(end) if range.inclusive => bound(end)?.checked_add(1)?,
        Some(end) => bound(end)?,
        None => len,
    };
    if !(0 <= start && start <= end && end <= len) {
        return None;
    }
    Some((
        usize::try_from(start).expect("checked above"),
        usize::try_from(end).expect("checked above"),
    ))
}

fn string(value: Value) -> Arc<str> {
    match value.plain() {
        Value::String(text) => text,
        _ => unreachable!("the checker guarantees a string"),
    }
}

fn float(value: Value) -> Float {
    match value.plain() {
        Value::Float(value) => value,
        _ => unreachable!("the checker guarantees a float"),
    }
}

fn arithmetic_error(code: &Fragment, kind: ArithError, id: NodeId, rhs: NodeId) -> EvalError {
    // Point at the operand at fault where there is one.
    let at = match kind {
        ArithError::DivisionByZero | ArithError::NegativeIntExponent => rhs,
        _ => id,
    };
    EvalError::new(kind.into(), code.node(at).span)
}

fn int_arith(op: ArithOp, a: &Int, b: &Int) -> Result<Int, ArithError> {
    match op {
        ArithOp::Add => a.add(b),
        ArithOp::Sub => a.sub(b),
        ArithOp::Mul => a.mul(b),
        ArithOp::FloorDiv => a.floor_div(b),
        ArithOp::Rem => a.rem(b),
        ArithOp::Pow => a.pow(b),
        ArithOp::Div => unreachable!("true division gives a float"),
    }
}

fn arith(op: ArithOp, kind: NumKind, left: Value, right: Value) -> Result<Value, ArithError> {
    if kind == NumKind::Int {
        let (a, b) = (int(left), int(right));
        if op == ArithOp::Div {
            let quotient = a.div(&b)?;
            return Ok(Value::Float(
                Float::new(quotient).expect("division gives a finite float"),
            ));
        }
        return int_arith(op, &a, &b).map(Value::Int);
    }
    let (a, b) = (float(left), float(right));
    let result = match op {
        ArithOp::Add => a.add(b),
        ArithOp::Sub => a.sub(b),
        ArithOp::Mul => a.mul(b),
        ArithOp::Div => a.div(b),
        ArithOp::FloorDiv => a.floor_div(b),
        ArithOp::Rem => a.rem(b),
        ArithOp::Pow => a.pow(b),
    };
    result.map(Value::Float)
}

fn keeps_mark(program: &Program, tests: &[TypeTest], value: &Value) -> bool {
    matches!(value, Value::Marked(_) | Value::Extern(_))
        && tests.iter().any(|test| passes(program, test, value))
}

/// Whether `value`, a value of `program`, passes `test`.
fn passes(program: &Program, test: &TypeTest, value: &Value) -> bool {
    match test {
        TypeTest::Mark(id) => return value.marks().any(|mark| mark.id == *id),
        TypeTest::Family(family) => {
            return value.marks().any(|mark| {
                matches!(&mark.id, crate::value::MarkId::Member { family: of, .. } if of == family)
            });
        }
        // A literal type holds plain values only.
        TypeTest::Literal(_) if matches!(value, Value::Marked(_)) => return false,
        TypeTest::Type(bound) => {
            return matches!(value, Value::Type(ty) if program.type_fits(ty, bound));
        }
        TypeTest::Exact(exact) => {
            return matches!(value, Value::Type(ty) if program.same_type(ty, exact));
        }
        _ => {}
    }
    match (test, value.plain_ref()) {
        (TypeTest::Callable(shape), Value::Function(function)) => program
            .body(function.body())
            .shape()
            .is_some_and(|own| own.fits(shape)),
        (TypeTest::AnyCallable, Value::Function(_))
        | (TypeTest::Int, Value::Int(_))
        | (TypeTest::Float, Value::Float(_))
        | (TypeTest::Bool, Value::Bool(_))
        | (TypeTest::String, Value::String(_))
        | (TypeTest::None, Value::None)
        | (TypeTest::List, Value::List(_))
        | (TypeTest::Range, Value::Range(_) | Value::SteppedRange(_))
        | (TypeTest::Bytes, Value::Bytes(_))
        | (TypeTest::Object, Value::Object(_)) => true,
        // Only a value of the literal's own kind: `1` is not `1.0`.
        (TypeTest::Literal(literal), value) => {
            std::mem::discriminant(literal) == std::mem::discriminant(value)
                && values_equal(literal, value)
        }
        _ => false,
    }
}

fn compare(op: CmpOp, kind: CmpKind, left: &Value, right: &Value) -> bool {
    let ordering = match (kind, left.plain_ref(), right.plain_ref()) {
        (CmpKind::Int, Value::Int(a), Value::Int(b)) => a.cmp(b),
        (CmpKind::Float, Value::Float(a), Value::Float(b)) => {
            a.get().partial_cmp(&b.get()).expect("floats are finite")
        }
        (CmpKind::IntFloat, Value::Int(a), Value::Float(b)) => a.cmp_f64(b.get()),
        (CmpKind::FloatInt | CmpKind::Number, Value::Float(a), Value::Int(b)) => {
            b.cmp_f64(a.get()).reverse()
        }
        (CmpKind::Number, Value::Int(a), Value::Int(b)) => a.cmp(b),
        (CmpKind::Number, Value::Float(a), Value::Float(b)) => {
            a.get().partial_cmp(&b.get()).expect("floats are finite")
        }
        (CmpKind::Number, Value::Int(a), Value::Float(b)) => a.cmp_f64(b.get()),
        (CmpKind::Bool, Value::Bool(a), Value::Bool(b)) => {
            debug_assert!(
                matches!(op, CmpOp::Eq | CmpOp::Ne),
                "booleans are not ordered"
            );
            a.cmp(b)
        }
        // UTF-8 orders strings as their code points do.
        (CmpKind::String, Value::String(a), Value::String(b)) => a.cmp(b),
        _ => unreachable!("the checker guarantees the operands' kinds"),
    };
    match op {
        CmpOp::Eq => ordering == Ordering::Equal,
        CmpOp::Ne => ordering != Ordering::Equal,
        CmpOp::Lt => ordering == Ordering::Less,
        CmpOp::Le => ordering != Ordering::Greater,
        CmpOp::Gt => ordering == Ordering::Greater,
        CmpOp::Ge => ordering != Ordering::Less,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_helpers_trace_and_call_depth_start_below_what_it_needs() {
        use crate::operation::tests::place;
        let call = |n| TraceStep::Call(place(n));
        let value = |n| TraceStep::Value(place(n));
        let want = || Mark::Needed(Lazy::done(Value::None), Need::Look, None);
        let below = Below {
            steps: Some(Arc::from([value(10), call(20), value(30)])),
            start: 1,
        };
        let suspended = vec![
            Mark::Step(call(1)),
            want(),
            Mark::Step(call(2)),
            Mark::Step(value(3)),
        ];
        let tasks = [
            Task::Look(Lazy::done(Value::None), None, false),
            Task::Return(place(4)),
        ];
        let helpers = needed(suspended, &tasks, &below, 7);
        let trace = |h: &Needed| h.below.steps().collect::<Vec<_>>();
        assert_eq!(helpers[0].calls, 8);
        assert_eq!(
            trace(&helpers[0]),
            [call(2), value(3), call(4), call(20), value(30)]
        );
        assert_eq!(helpers[1].calls, 6);
        assert_eq!(trace(&helpers[1]), [call(20), value(30)]);

        // The second helper finds another need with no intervening steps.
        let nested = needed(vec![Mark::Step(call(5)), want()], &[], &helpers[1].below, 6);
        assert_eq!(nested[0].calls, 6);
        assert_eq!(trace(&nested[0]), trace(&helpers[1]));
    }

    #[test]
    fn an_alias_keeps_each_read_in_the_failure_trace() {
        use crate::operation::tests::{place, string};
        let mut builder = crate::ir::ProgramBuilder::new();
        let reason = string(&mut builder, "stop");
        let mut value = builder.add(NodeKind::Abort(reason), place(10));
        let reads = [20, 30, 40, 50, 60];
        for at in reads {
            let slot = builder.slot(value);
            value = builder.add(NodeKind::Load(SlotRef::local(slot)), place(at));
        }
        let error = evaluate(builder.finish(value)).unwrap_err();
        assert_eq!(error.span, place(10));
        assert_eq!(error.trace, reads.map(|at| TraceStep::Value(place(at))));
    }

    #[test]
    fn identical_list_steps_keep_their_origin_across_suspension() {
        use crate::operation::tests::{Deferred, Host, int, place};
        use crate::{LazyValue, RawAnswer, Run, RunStop};

        let mut builder = crate::ir::ProgramBuilder::new();
        let op = builder.add_operation(crate::ir::Operation {
            name: "test:read".into(),
            ordered: false,
            param_names: vec![],
            params: vec![],
            result: RtType::Any,
            throws: vec![],
        });
        let root = int(&mut builder, 0);
        let later = Deferred::new(Host::new(vec![vec![]], |_| {
            RawAnswer::Value(Value::List(List::one(Lazy::done(Value::from(7)), None)))
        }));
        let graph = Arc::new(Graph::with_operations(builder.finish(root), later.clone()));
        let source = Lazy::operation(op, Box::new([]), place(1), false);
        let rest = || {
            let step = crate::rest::Step::Convert {
                source: source.clone(),
                coercion: Arc::new(Coercion::Float),
            };
            LazyValue(Lazy::rest(step, place(2), None, false))
        };
        // Ask for the same fingerprint at three different stages.
        let steps = [rest(), rest(), rest()];
        let identity = graph.identity(&steps[0]);
        let run = |step: &LazyValue| Run::for_value(graph.clone(), step.clone(), true).step();
        for step in &steps {
            assert!(matches!(run(step), RunStop::Waiting(_)));
        }
        assert_eq!(identity, graph.identity(&steps[1]));
        assert_eq!(later.give(), 1);
        for step in &steps {
            let RunStop::Finished(Ok(value)) = run(step) else {
                panic!("the new request should finish the abandoned work")
            };
            assert_eq!(value.to_string(), "[7.0]");
            assert_eq!(identity, graph.identity(step));
        }
    }

    #[test]
    fn completing_shared_children_takes_linear_work() {
        let mut builder = crate::ir::ProgramBuilder::new();
        let root = crate::operation::tests::int(&mut builder, 1);
        let graph = Graph::new(Arc::new(builder.finish(root)));
        let mut machine = Machine::new(&graph, false);
        let mut value = Lazy::done(Value::None);
        const DEPTH: usize = 64;
        for _ in 0..DEPTH {
            value = Lazy::done(Value::List(List::new([value.clone(), value])));
        }
        machine.tasks.clear();
        machine.tasks.push(Task::CompleteLazy(value.clone()));
        let mut steps = 0;
        while let Some(task) = machine.tasks.pop() {
            steps += 1;
            assert!(steps <= DEPTH * 6, "visited a shared subtree repeatedly");
            machine.step(task).unwrap();
        }
        assert!(value.complete());
    }

    #[test]
    fn list_continuations_do_not_enlarge_a_task() {
        // Every value pushes a Fill. Inlining the chunk buffer would
        // grow even unrelated calls from 80 to 104 bytes per task.
        assert!(std::mem::size_of::<Task>() <= 80);
    }

    #[test]
    fn a_lazy_values_state_is_no_larger_than_before_cycles_failed_as_one() {
        // Every lazy value holds one: 48 bytes at `0b0ccda`.
        assert!(std::mem::size_of::<State>() <= 48);
    }
}
