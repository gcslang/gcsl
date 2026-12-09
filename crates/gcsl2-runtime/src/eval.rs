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

mod keys;
mod lists;

use std::cmp::Ordering;
use std::sync::{Arc, Weak};

use gcsl2_diagnostics::Span;

use crate::error::{ArithError, ErrorKind, EvalError, Sequence, TraceStep};
use crate::float::Float;
use crate::graph::{Calling, Graph, Waited};
use crate::int::Int;
use crate::ir::{
    ArithOp, ArmTest, BodyId, CmpKind, CmpOp, Coercion, ContainsKind, Dynamic, ExitKind,
    FieldSource, Fragment, FragmentId, Iterate, JoinKind, ListSource, NodeId, NodeKind, NumKind,
    OpId, Program, Slot, SlotRef, TypeTest,
};
use crate::key::{Key, KeyFilter};
use crate::lazy::{
    Activation, Code, Context, Env, Lazy, RunId, State, capture, catcher, entered_outside, within,
};
use crate::operation::{
    CallId, CallKey, Given, LazyValue, Line, Need, Pending, RawAnswer, RawCall, RawDemand, Settle,
};
use crate::types::{RtType, TypeDefKind};
use crate::value::{
    Cursor, FieldName, Function, Gathered, List, MarkId, Marked, Next, Object, Range, Shape, Value,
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

pub(crate) fn check_value(graph: &Graph, value: Value, ty: RtType) -> bool {
    let strand = Strand {
        tasks: vec![Task::TestType],
        values: vec![value, Value::Type(Arc::new(ty))],
        ..Strand::empty()
    };
    matches!(
        Machine::resume(graph, strand, Line::new(), false).run_until_stopped(),
        Stopped::Finished(Ok(Value::Bool(true)))
    )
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

/// How many characters of a host's answer an abort for a broken
/// declaration shows.
const MAX_ANSWER_SHOWN: usize = 200;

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
    /// Compute every field or item of a value, if it is an object or a
    /// list.
    CompleteValue(Value),
    /// Compute a lazy value in full.
    CompleteLazy(Lazy),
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
    Reach(Box<Cursor>, usize),
    /// Go on computing a list's rest: see [`crate::rest`].
    Rest(Box<lists::RestWork>),
    /// Go on finding two lists' lengths, to compare them.
    EqualLengths(Box<lists::EqualLengths>),
    /// Compute a node that is a step of a block, not its value: the block
    /// does not use what it gives. A step that reads a slot is a step of
    /// ordered code the strand can run ahead of: see "Ordered calls" in
    /// the module's documentation.
    Step(NodeId),
    /// Compute in full the value on the top of the value stack, taking it
    /// off.
    CompletePopped,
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
    Overtaking { awaiter: Awaiter, values: usize },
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
    /// Check an answer given as a handle after its own value is known.
    TestHandleAnswer(OpId, Span),
    /// Record on the line that issued it that the pending result of ordered
    /// call number `u64`, given as a handle, was received: failed if a
    /// failure unwinds past this, and not if this is reached.
    Received(Weak<Line>, u64),
    /// Calls the callable on the value stack with arguments from a host.
    CallFromHost(Vec<(Lazy, RtType)>, Span),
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
    /// Take the exit the iteration with these slots took off the value
    /// stack, and go on as it says.
    LoopExit(Box<Looping>, Box<[Lazy]>),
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
    TestType,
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
    /// Take the value on the top of the value stack and push it, so that,
    /// if it is a function in an object, no read through an object binds
    /// it: see [`NodeKind::KeepOwn`].
    KeepOwn,
    /// Take the function on the top of the value stack and call it, as
    /// call node `NodeId` asks.
    Call(NodeId),
    /// Return from a call, made at the span, to the code that made it.
    Return(Span),
}

/// A `try` that is running.
struct TryFrame {
    /// The run of its body, which code it runs runs in.
    activation: Arc<Activation>,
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

/// A test of whether a value is of a type, made a step at a time, so that
/// what it needs of the value is computed as it would be anywhere else,
/// without recursing: each frame is what is left to do.
struct TypeTesting {
    frames: Vec<TestFrame>,
    /// The answer to the last test made, if one was.
    answer: Option<bool>,
    /// Whether an integer passes where a float is expected, as a value
    /// that is to be converted to the type does.
    ints_as_floats: bool,
}

enum TestFrame {
    /// Test a value against a type.
    Test(Lazy, RtType),
    /// If the last test passed, these must hold too, the last first; the
    /// answer is whether all do.
    All(Vec<Goal>),
    /// If the last test failed, test the value against these, the last
    /// first; the answer is whether any passes.
    Any(Lazy, Vec<RtType>),
    /// If the last test passed, the answer is whether this passes too;
    /// otherwise it is `true`. A field a type for other fields takes must
    /// be of its type.
    Then(Lazy, RtType),
}

/// What a test of a value's type must find.
enum Goal {
    /// That a value is of a type.
    Is(Lazy, RtType),
    /// That if a key is of a type, a value is of another: a field a type
    /// for other fields takes must be of its type.
    Implies {
        key: Lazy,
        key_ty: RtType,
        value: Lazy,
        value_ty: RtType,
    },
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
    Range {
        next: Int,
        end: Int,
        inclusive: bool,
    },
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
    /// The inputs the next iteration is given for its item, if there is a
    /// next iteration, or the rest of a list to compute before it is known.
    fn next(&mut self, program: &Program) -> Result<Option<Vec<Lazy>>, Lazy> {
        Ok(match self {
            Items::Nothing => Some(Vec::new()),
            Items::List { cursor, positions } => {
                let position = cursor.position();
                let item = match cursor.next() {
                    Next::Item(item) => item,
                    Next::End => return Ok(None),
                    Next::Need(rest) => return Err(rest),
                };
                let position =
                    Int::from(i64::try_from(position).expect("lists are shorter than 2 ** 63"));
                Some(if *positions {
                    vec![Lazy::done(Value::Int(position)), item]
                } else {
                    vec![item]
                })
            }
            Items::Range {
                next,
                end,
                inclusive,
            } => {
                let more = if *inclusive {
                    *next <= *end
                } else {
                    *next < *end
                };
                if !more {
                    return Ok(None);
                }
                let value = next.clone();
                match next.add(&Int::from(1)) {
                    Ok(following) => *next = following,
                    // There is no larger integer, so this is the last.
                    Err(_) => {
                        *end = value.clone();
                        *inclusive = false;
                    }
                }
                Some(vec![Lazy::done(Value::Int(value))])
            }
            Items::String { text, offset } => {
                let Some(c) = text[*offset..].chars().next() else {
                    return Ok(None);
                };
                *offset += c.len_utf8();
                Some(vec![Lazy::done(Value::String(c.to_string().into()))])
            }
            Items::Object {
                object,
                next,
                keys,
                bind,
            } => loop {
                let Some(field) = object.fields().get(*next).cloned() else {
                    return Ok(None);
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
                    break Some(vec![Lazy::done(key.to_value()), field]);
                }
            },
            Items::Pull { .. } => unreachable!("a pulled item is pulled by a call"),
        })
    }
}

/// A value whose debug form is being made, and the values in it that have
/// forms of their own, whose forms are given in this order.
struct Showing {
    value: Value,
    own: Vec<Arc<Marked>>,
}

/// Pairs of values still to compare for equality.
struct Equal {
    /// The pairs, the next last.
    pairs: Vec<(Lazy, Lazy)>,
    /// Whether to push the opposite of the answer, as for `!=`.
    negate: bool,
    /// How values of types that say what they are compared by are
    /// compared, if any can be met.
    by: Option<Arc<Projection>>,
    /// The marks whose values' projections are being compared, each with
    /// the number of pairs there were below its projections: a pair met
    /// above them is part of comparing them.
    projecting: Vec<(MarkId, usize)>,
}

impl Equal {
    /// A comparison of `pairs`, pushing the opposite of the answer if
    /// `negate` is set, comparing values of types that say what they are
    /// compared by as `by` says.
    fn new(pairs: Vec<(Lazy, Lazy)>, negate: bool, by: Option<Arc<Projection>>) -> Self {
        Equal {
            pairs,
            negate,
            by,
            projecting: Vec::new(),
        }
    }
}

/// How an equality compares two values that carry the mark of a type with
/// an `impl` of `Equatable`: by what `project` gives for each, their
/// `equalBy()`. See [`ir::EqualBy`](crate::ir::EqualBy).
struct Projection {
    project: Function,
    /// The tests a value passes if it carries such a mark.
    tests: Arc<[TypeTest]>,
    /// Where the comparison is written.
    span: Span,
}

/// The fields of the items of a list a block spreads, merged.
struct Merge {
    /// The item to add next.
    items: Cursor,
    fields: Gathered,
}

/// A search for a value among a list's items.
struct Contains {
    needle: Lazy,
    /// The item to look at next.
    items: Cursor,
    /// Whether to push the opposite of the answer, as for `not in`.
    negate: bool,
    /// How items of types that say what they are compared by are
    /// compared, if any can be met.
    by: Option<Arc<Projection>>,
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
                    Some(Given::Handle(value)) => values.extend(value.upgrade()),
                    _ => {}
                },
                Task::Force(value)
                | Task::Resume(value, ..)
                | Task::Look(value, ..)
                | Task::CompleteLazy(value)
                | Task::Prepare(value, _) => values.push(value.clone()),
                Task::EndEntry(steps) => steps.dependencies(values),
                Task::TryEnd(frame) => frame.activation.steps().dependencies(values),
                Task::Unwinding(unwinding) => {
                    unwinding.frame.activation.steps().dependencies(values)
                }
                Task::CallFromHost(args, _) => {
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
        for env in &mut self.envs {
            taken.extend(env.values.take());
        }
        for value in std::mem::take(&mut self.values) {
            taken.extend(value.into_parts());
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

/// What `tasks` say of where the strand running them is, from the top:
/// what needed each value being computed, the value a piece of work cut
/// from a strand needs next, and each call under way, as steps of a trace;
/// and the values it will certainly need.
fn marks(tasks: &[Task]) -> impl Iterator<Item = Mark> + '_ {
    tasks.iter().rev().filter_map(|task| match task {
        Task::Fill {
            need: Some(span), ..
        }
        | Task::Resume(_, Some(span), _) => Some(Mark::Step(TraceStep::Value(*span))),
        Task::Return(span) => Some(Mark::Step(TraceStep::Call(*span))),
        Task::CompleteLazy(lazy) => Some(Mark::Needed(lazy.clone(), Need::Complete, None)),
        Task::Look(lazy, need, _) => Some(Mark::Needed(lazy.clone(), Need::Look, *need)),
        Task::Prepare(lazy, parts) => Some(Mark::Needed(lazy.clone(), Need::Parts(parts), None)),
        Task::EndEntry(entry) => Some(Mark::Awaits(Awaiter::Entry(entry.clone()))),
        Task::TryEnd(frame) => Some(Mark::Awaits(Awaiter::Try(frame.activation.clone()))),
        Task::Unwinding(unwinding) => Some(Mark::Awaits(Awaiter::Try(
            unwinding.frame.activation.clone(),
        ))),
        _ => None,
    })
}

fn prepare(lazy: Lazy, need: Need) -> Option<Task> {
    match need {
        Need::Lazy => None,
        Need::Look => Some(Task::Look(lazy, None, true)),
        Need::Complete => Some(Task::CompleteLazy(lazy)),
        Need::Parts(parts) => Some(Task::Prepare(lazy, parts)),
    }
}

/// The values `marks`, a stopped strand's from the top, say it will need,
/// the next first, each with what needed it: the steps of `marks` below it,
/// then those `below` the strand. `calls` is how many calls are under way
/// below every mark.
fn needed(marks: impl IntoIterator<Item = Mark>, below: &Below, calls: usize) -> Vec<Needed> {
    let mut steps = Vec::new();
    let mut found = Vec::new();
    let mut calls_above = 0;
    for mark in marks {
        match mark {
            Mark::Step(step) => {
                calls_above += usize::from(matches!(
                    step,
                    TraceStep::Call(_) | TraceStep::DefinedCall { .. }
                ));
                steps.push(step);
            }
            Mark::Needed(lazy, prepare, need) => {
                found.push((lazy, prepare, need, steps.len(), calls_above));
            }
            Mark::Awaits(_) => {}
        }
    }
    if found.is_empty() {
        return Vec::new();
    }
    steps.extend(below.steps());
    let steps: Arc<[TraceStep]> = steps.into();
    found
        .into_iter()
        .map(|(lazy, prepare, need, start, above)| Needed {
            lazy,
            prepare,
            need,
            calls: calls + calls_above - above,
            below: Below {
                steps: Some(steps.clone()),
                start,
            },
        })
        .collect()
}

/// Runs a [`Strand`] of a graph's program, which it borrows while it runs.
pub(crate) struct Machine<'p> {
    graph: &'p Graph,
    program: &'p Program,
    /// Which run of the evaluator this is, as the values it computes
    /// record: see [`crate::graph`].
    run: RunId,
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
    /// The main line the ordered calls it issues are numbered on: the
    /// request's that runs it.
    line: Arc<Line>,
    /// What the strand must stop and wait for, once the task that found
    /// it has pushed the task that goes on when it is settled.
    stopping: Option<RawDemand>,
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
}

impl<'p> Machine<'p> {
    /// A machine that computes the value of `graph`'s program in full,
    /// cutting its strand as [`cut`] says if `cutting` is set and the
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
            run: graph.start_run(),
            tasks,
            values,
            envs,
            calls,
            context,
            entry,
            line,
            stopping: None,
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
                let mut demands = vec![demand];
                self.steps_waiting(&mut demands);
                let found = self.needed();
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
                Task::Rethrow(error, context) => Err(((*error).clone(), context)),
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
                    let waited = lazy.fail(&mut error, |error| {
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
                // A step whose call failed, computed before a call that
                // failure overtook, failed: the work above what waits for
                // the step is given up, and the failure goes on from there,
                // as if the strand had waited for the step in order.
                // Otherwise the strand waits for the call, as it was about
                // to.
                Task::Overtaking { awaiter, values } => match self.awaiter_at(&awaiter) {
                    Some(at) => self.give_up(at, &error),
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
                        let steps = frame.activation.steps().take();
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
        // Each call under way has its `Return` on the stack, but those the
        // strand began with.
        let returns = self
            .tasks
            .iter()
            .filter(|task| matches!(task, Task::Return(_)))
            .count();
        let marks = std::mem::take(&mut self.found)
            .into_iter()
            .chain(marks(&self.tasks));
        needed(marks, &self.below, self.calls - returns)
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
        let steps = frame.activation.steps().take();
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
            Task::Apply(id) => {
                if self.apply_waits(id) {
                    return Ok(());
                }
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
                let lazy = object.fields()[index].clone();
                if *bind {
                    self.tasks
                        .push(Task::Bind(Lazy::done(Value::Object(object))));
                }
                self.force_at(&lazy, Some(self.code().node(id).span));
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
                self.tasks
                    .push(Task::Bind(Lazy::done(Value::Object(object))));
                self.force_at(&lazy, Some(self.code().node(id).span));
            }
            Task::TestType => {
                let Value::Type(ty) = self.pop() else {
                    unreachable!("the checker guarantees a type");
                };
                let value = self.pop();
                let testing = TypeTesting {
                    frames: vec![TestFrame::Test(Lazy::done(value), (*ty).clone())],
                    answer: None,
                    ints_as_floats: false,
                };
                self.test_type(Box::new(testing));
            }
            Task::TestValue(mut testing, ty) => {
                let value = self.pop();
                self.test_step(&mut testing, value, ty);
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
                        let lazy = object.fields()[at].clone();
                        self.force_at(&lazy, Some(node.span));
                    }
                    _ if *optional => self.values.push(Value::None),
                    _ => {
                        let kind = ErrorKind::KeyNotFound { key: key.written() };
                        return Err(EvalError::new(kind, node.span));
                    }
                }
            }
            Task::Bind(object) => {
                let value = self.pop();
                let value = match &value {
                    Value::Function(function) => {
                        function.bind(&object).map_or(value, Value::Function)
                    }
                    _ => value,
                };
                self.values.push(value);
            }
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
            Task::Return(_) => {
                self.envs.pop();
                self.calls -= 1;
            }
            Task::Convert(coercion, span) => {
                // A list converted to a tuple, or to a union that has one,
                // has its length found first, which chooses the tuple.
                if let Some(Value::List(list)) = self.values.last().map(Value::plain_ref)
                    && list.finished().is_none()
                    && lists::converts_to_tuple(self.program, &coercion)
                {
                    let cursor = Box::new(Cursor::new(list));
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
            Task::Equality(id) => {
                let node = self.code().node(id);
                let (negate, tests) = match &node.kind {
                    NodeKind::Compare(op, ..) => (*op == CmpOp::Ne, None),
                    NodeKind::EqualBy { negate, by, .. } => (*negate, Some(by.tests.clone())),
                    _ => unreachable!("only comparisons compare for equality"),
                };
                let span = node.span;
                let right = Lazy::done(self.pop());
                let left = Lazy::done(self.pop());
                let by = tests.map(|tests| self.projection(tests, span));
                self.tasks
                    .push(Task::Equal(Equal::new(vec![(left, right)], negate, by)));
            }
            Task::Equal(mut equal) => match equal.pairs.pop() {
                Some((left, right)) => {
                    // The projections whose pairs are all compared are
                    // done with.
                    let below = equal.pairs.len();
                    equal.projecting.retain(|(_, under)| *under <= below);
                    self.tasks.push(Task::EqualStep(equal));
                    // Forced in order, so the right is on top.
                    self.force_later(right);
                    self.force_later(left);
                }
                None => self.values.push(Value::Bool(!equal.negate)),
            },
            Task::EqualStep(equal) => self.equal_step(equal),
            Task::Contains(id) => {
                let node = self.code().node(id);
                let NodeKind::Contains { negate, by, .. } = &node.kind else {
                    unreachable!("only `in` looks in lists");
                };
                let (negate, tests, span) =
                    (*negate, by.as_ref().map(|by| by.tests.clone()), node.span);
                let Value::List(items) = self.pop().plain() else {
                    unreachable!("the checker guarantees a list");
                };
                let needle = Lazy::done(self.pop());
                let by = tests.map(|tests| self.projection(tests, span));
                self.tasks.push(Task::ContainsNext(Contains {
                    needle,
                    items: Cursor::new(&items),
                    negate,
                    by,
                }));
            }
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
            Task::ContainsNext(mut contains) => {
                let item = match contains.items.next() {
                    Next::Item(item) => item,
                    Next::End => {
                        self.values.push(Value::Bool(contains.negate));
                        return Ok(());
                    }
                    Next::Need(rest) => {
                        self.tasks.push(Task::ContainsNext(contains));
                        self.tasks.push(Task::Discard);
                        self.force(&rest);
                        return Ok(());
                    }
                };
                let pair = (contains.needle.clone(), item);
                let by = contains.by.clone();
                self.tasks.push(Task::ContainsCheck(contains));
                self.tasks
                    .push(Task::Equal(Equal::new(vec![pair], false, by)));
            }
            Task::LoopStart(id) => self.loop_start(id),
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
            Task::ShowRender(showing) => {
                let mut forms: Vec<Arc<str>> = (0..showing.own.len())
                    .map(|_| match self.pop().plain() {
                        Value::String(text) => text,
                        _ => unreachable!("the checker guarantees `debugString` gives a string"),
                    })
                    .collect();
                forms.reverse();
                let mut text = String::new();
                crate::value::write_shown(&mut text, &showing.value, &|marked| {
                    showing
                        .own
                        .iter()
                        .position(|own| Arc::ptr_eq(own, marked))
                        .map(|at| forms[at].clone())
                })
                .expect("writing to a string cannot fail");
                self.values.push(Value::String(text.into()));
            }
            Task::LoopExit(looping, slots) => self.loop_exit(looping, &slots),
            Task::ContainsCheck(contains) => {
                if boolean(self.pop()) {
                    self.values.push(Value::Bool(!contains.negate));
                } else {
                    self.tasks.push(Task::ContainsNext(contains));
                }
            }
            Task::Force(lazy) => self.force(&lazy),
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
            Task::TestHandleAnswer(op, place) => {
                let value = self.pop();
                self.test_answer(op, place, Given::Value(value))?;
            }
            Task::Received(line, number) => {
                if let Some(line) = line.upgrade() {
                    line.received(number, false);
                }
            }
            Task::CallFromHost(args, place) => self.call_from_host(args, place)?,
            Task::StartHostCall(call) => {
                if !boolean(self.pop()) {
                    return Err(host_call_error(
                        call.place,
                        "an argument does not fit its parameter",
                    ));
                }
                self.start_call(&call.function, call.inputs, call.place)?;
            }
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
            } => match pending.answer() {
                Some(given) => {
                    // A different run can take this work up. Report the
                    // failure on the line that issued the call. Whether a
                    // handle fails is known once its value is computed.
                    if let Some((line, number)) = order {
                        if matches!(given, Given::Handle(_)) {
                            self.tasks.push(Task::Received(line, number));
                        } else if let Some(line) = line.upgrade() {
                            line.received(number, !matches!(given, Given::Value(_)));
                        }
                    }
                    self.received_answer(call, op, place, given)?;
                }
                // Work is taken up once what it waits for is given, so this
                // is only when another run took it up and set it aside
                // again since that was seen: wait again.
                None => {
                    let demand = RawDemand {
                        call,
                        place,
                        chain: chain(&self.tasks, &self.below, place),
                        settle: pending.settle().clone(),
                    };
                    self.tasks.push(Task::Receive {
                        op,
                        place,
                        call,
                        pending,
                        order,
                    });
                    self.stopping = Some(demand);
                }
            },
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
                self.tasks.push(Task::CompleteValue(value.clone()));
            }
            Task::CompleteValue(value) => {
                // A list's rest is a part, computed in full after its
                // known items.
                let (parts, rest) = match value.plain_ref() {
                    Value::Object(object) => (object.fields(), None),
                    Value::List(list) => (list.known(), list.rest()),
                    _ => (&[][..], None),
                };
                self.tasks.extend(rest.cloned().map(Task::CompleteLazy));
                self.tasks
                    .extend(parts.iter().rev().cloned().map(Task::CompleteLazy));
            }
            Task::CompleteLazy(lazy) => {
                self.tasks.push(Task::CompletePopped);
                self.force(&lazy);
            }
            Task::Prepare(lazy, parts) => {
                self.tasks.push(Task::Discard);
                self.tasks.push(Task::PrepareParts(parts));
                self.force(&lazy);
            }
            Task::PrepareParts(need) => {
                let value = self
                    .values
                    .last()
                    .expect("the container was computed")
                    .plain_ref();
                // A list's rest is the same container, continued, so it is
                // prepared as the list is.
                let (parts, rest) = match value {
                    Value::List(list) => (list.known(), list.rest()),
                    Value::Object(object) => (object.fields(), None),
                    _ => (&[][..], None),
                };
                let rest = rest.cloned().map(|rest| Task::Prepare(rest, need));
                self.tasks.extend(rest);
                self.tasks.extend(
                    parts
                        .iter()
                        .rev()
                        .cloned()
                        .filter_map(|part| prepare(part, *need)),
                );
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
                    && list.finished().is_none()
                {
                    let cursor = Box::new(Cursor::new(list));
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
            Task::Rest(work) => self.rest_step(work),
            Task::EqualLengths(work) => self.equal_lengths(work),
            Task::CompletePopped => {
                let value = self.pop();
                self.tasks.push(Task::CompleteValue(value));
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

    /// Compares the values of the pair `equal` last took, which are on the
    /// top of the value stack, then goes on with the rest.
    /// Starts showing the value of show node `id`, computed in full on the
    /// top of the value stack, with the function that gives a form under
    /// it: each value in it whose type has a form of its own, which its
    /// marks tell, is given its form by a call, and none inside it is
    /// looked at; [`Task::ShowRender`] then writes the whole.
    fn show(&mut self, id: NodeId) {
        let node = self.code().node(id);
        let NodeKind::ShowBy { by, .. } = &node.kind else {
            unreachable!("only a show node shows");
        };
        let (tests, span) = (by.tests.clone(), node.span);
        let value = self.pop();
        let Value::Function(project) = self.pop().plain() else {
            unreachable!("the checker gives a show node a function that gives forms");
        };
        let mut own: Vec<Arc<Marked>> = Vec::new();
        let mut pending = vec![value.clone()];
        while let Some(part) = pending.pop() {
            match &part {
                Value::Marked(marked) => {
                    if tests.iter().any(|test| passes(self.program, test, &part)) {
                        if !own.iter().any(|seen| Arc::ptr_eq(seen, marked)) {
                            own.push(marked.clone());
                        }
                    } else {
                        pending.push(marked.value.clone());
                    }
                }
                Value::List(list) => pending.extend(list.parts().filter_map(Lazy::value)),
                Value::Object(object) => {
                    pending.extend(object.fields().iter().filter_map(Lazy::value));
                }
                _ => {}
            }
        }
        let forms: Vec<Lazy> = own
            .iter()
            .map(|marked| {
                Lazy::call(
                    project.clone(),
                    vec![Some(Lazy::done(Value::Marked(marked.clone())))],
                    span,
                    self.context.clone(),
                    true,
                )
            })
            .collect();
        self.tasks
            .push(Task::ShowRender(Box::new(Showing { value, own })));
        // The first is forced first, and so is deepest on the value stack.
        for form in forms.into_iter().rev() {
            self.force_later(form);
        }
    }

    /// How a comparison at `span` compares values of types that say what
    /// they are compared by, which carry the marks `tests` test for: by the
    /// function on the top of the value stack, which it takes off.
    fn projection(&mut self, tests: Arc<[TypeTest]>, span: Span) -> Arc<Projection> {
        let Value::Function(project) = self.pop().plain() else {
            unreachable!("the checker gives a comparison a function that projects");
        };
        Arc::new(Projection {
            project,
            tests,
            span,
        })
    }

    fn equal_step(&mut self, mut equal: Equal) {
        let right = self.pop();
        let left = self.pop();
        // A range cannot be compared, which the checker sees everywhere but
        // in what an `equalBy()` gives, whose type is `Any`. Two ranges
        // compared there are a mistake, and not merely unequal: a value
        // would not equal itself.
        if !equal.projecting.is_empty()
            && (matches!(left.plain_ref(), Value::Range(_))
                || matches!(right.plain_ref(), Value::Range(_)))
            && let Some(by) = &equal.by
        {
            let kind = ErrorKind::InvalidArgument {
                parameter: "equalBy".into(),
                reason: "`equalBy()` gave a range, which cannot be compared".into(),
            };
            self.tasks
                .push(Task::Fail(Box::new(EvalError::new(kind, by.span))));
            return;
        }
        let same = match (&left, &right) {
            // Marked values are equal when they are of the same type and
            // their payloads are equal; or, for a type that says what it is
            // compared by, what it says for each.
            (Value::Marked(marked), Value::Marked(other)) => {
                if marked.mark.id != other.mark.id {
                    false
                } else if let Some(by) = equal.by.clone()
                    && by
                        .tests
                        .iter()
                        .any(|test| passes(self.program, test, &left))
                {
                    // A projection that leads back to a value of a type
                    // whose projection is being compared would go on
                    // without end.
                    let id = marked.mark.id.clone();
                    if equal
                        .projecting
                        .iter()
                        .any(|(projecting, _)| *projecting == id)
                    {
                        let kind = ErrorKind::EqualityLoop {
                            name: marked.mark.shown.clone(),
                        };
                        self.tasks
                            .push(Task::Fail(Box::new(EvalError::new(kind, by.span))));
                        return;
                    }
                    equal.projecting.push((id, equal.pairs.len()));
                    let project = |value: &Value| {
                        Lazy::call(
                            by.project.clone(),
                            vec![Some(Lazy::done(value.clone()))],
                            by.span,
                            self.context.clone(),
                            true,
                        )
                    };
                    equal.pairs.push((project(&left), project(&right)));
                    true
                } else {
                    equal.pairs.push((
                        Lazy::done(marked.value.clone()),
                        Lazy::done(other.value.clone()),
                    ));
                    true
                }
            }
            (Value::Marked(_), _) | (_, Value::Marked(_)) => false,
            // Types are equal when they have the same values.
            (Value::Type(left), Value::Type(right)) => self.program.same_type(left, right),
            // Objects are equal when they have the same keys, in any order,
            // with equal values.
            (Value::Object(left), Value::Object(right)) => {
                if left.fields().len() == right.fields().len() {
                    let mut pairs = Vec::with_capacity(left.fields().len());
                    let mut same = true;
                    for (name, value) in left.shape().fields().iter().zip(left.fields()) {
                        match right.shape().position(&name.key) {
                            Some(at) => pairs.push((value.clone(), right.fields()[at].clone())),
                            None => {
                                same = false;
                                break;
                            }
                        }
                    }
                    // The first fields are compared first.
                    equal.pairs.extend(pairs.into_iter().rev());
                    same
                } else {
                    false
                }
            }
            (Value::List(left), Value::List(right)) => match (left.finished(), right.finished()) {
                (Some(left), Some(right)) => {
                    if left.len() == right.len() {
                        // The first items are compared first.
                        equal
                            .pairs
                            .extend(left.iter().cloned().zip(right.iter().cloned()).rev());
                        true
                    } else {
                        false
                    }
                }
                // Lengths first, found by reaching each list's end.
                _ => {
                    self.tasks
                        .push(Task::EqualLengths(Box::new(lists::EqualLengths {
                            left: Cursor::new(left),
                            right: Cursor::new(right),
                            lists: (left.clone(), right.clone()),
                            equal,
                        })));
                    return;
                }
            },
            (Value::Function(left), Value::Function(right)) => {
                left.same(right)
                    || self.graph.identities.callable(left) == self.graph.identities.callable(right)
            }
            _ => self::equal(&left, &right),
        };
        if same {
            self.tasks.push(Task::Equal(equal));
        } else {
            self.values.push(Value::Bool(equal.negate));
        }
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
        let mut inputs = call_inputs(
            program,
            &function,
            args.iter()
                .map(|arg| arg.map(|slot| env.slot(program, slot).clone())),
        );
        match state {
            // A lambda that changes its caller's bindings takes their
            // values, and gives its result with their new values.
            Some(state) if body.is_stateful() => inputs.push(Some(state)),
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
        inputs: Vec<Option<Lazy>>,
        span: Span,
    ) -> Result<(), EvalError> {
        if self.calls == MAX_CALL_DEPTH {
            return Err(EvalError::new(ErrorKind::CallTooDeep, span));
        }
        let program = self.program;
        let body = program.body(function.body());
        let (fragment, body_id) = function.body();
        // A call of the library from the author's code runs in a context
        // of its own, which the values it makes hold: see
        // `Activation::entering`.
        if let Some(call) = program.library_entered(span, function.body()) {
            let outer = self.context.clone();
            self.context = Some(Activation::entering(outer.clone(), call));
            self.tasks.push(Task::Restore(outer));
        }
        let (_, env) = run(
            program,
            fragment,
            body_id,
            inputs,
            function.outer(),
            &self.context,
        );
        self.calls += 1;
        self.tasks.push(Task::Return(span));
        self.tasks.push(Task::Eval(
            body.entry_node().expect("a function's body has an entry"),
        ));
        self.envs.push(env);
        Ok(())
    }

    fn call_from_host(&mut self, args: Vec<(Lazy, RtType)>, place: Span) -> Result<(), EvalError> {
        let Value::Function(function) = self.pop().plain() else {
            return Err(host_call_error(place, "expected a callable"));
        };
        let body = self.program.body(function.body());
        let Some(shape) = body.shape() else {
            return Err(host_call_error(place, "this callable needs a signature"));
        };
        if body.is_stateful() {
            return Err(host_call_error(
                place,
                "this callable needs its caller's bindings",
            ));
        }
        let rest = shape.params.last().is_some_and(|param| param.rest);
        let fixed = shape.params.len() - usize::from(rest);
        if (!rest && args.len() > fixed)
            || shape
                .params
                .iter()
                .take(fixed)
                .skip(args.len())
                .any(|param| !param.default)
        {
            return Err(host_call_error(
                place,
                "the number of arguments does not fit the callable",
            ));
        }
        let mut inputs = Vec::with_capacity(body.input_count());
        if body.is_method() {
            let receiver = function
                .this()
                .cloned()
                .ok_or_else(|| host_call_error(place, "the method needs a receiver"))?;
            inputs.push(Some(receiver));
        }
        let mut goals = Vec::new();
        let mut tail = Vec::new();
        for (index, (value, ty)) in args.into_iter().enumerate() {
            let param = index.min(fixed);
            if let Some(expected) = body.host_params().get(param)
                && !self.program.type_fits(&ty, expected)
            {
                goals.push(Goal::Is(value.clone(), expected.clone()));
            }
            // Converted as a call written in GCSL converts it, once the
            // test has found that it fits.
            let value = match body.host_coercions().get(param).cloned().flatten() {
                Some(coercion) => coerce(self.program, value, &coercion, place, &self.context),
                None => value,
            };
            if index < fixed {
                inputs.push(Some(value));
            } else {
                tail.push(value);
            }
        }
        inputs.resize(fixed + usize::from(body.is_method()), None);
        if rest {
            inputs.push(Some(Lazy::done(Value::List(List::new(tail)))));
        }
        for param in &shape.params {
            if param.call_only {
                inputs.push(Some(Lazy::done(Value::object(std::iter::empty::<(
                    &str,
                    Value,
                )>()))));
            }
        }
        if inputs.len() != body.input_count() {
            return Err(host_call_error(
                place,
                "the arguments do not supply the callable's inputs",
            ));
        }
        goals.reverse();
        self.tasks.push(Task::StartHostCall(Box::new(HostCall {
            function,
            inputs,
            place,
        })));
        self.test_type(Box::new(TypeTesting {
            frames: vec![TestFrame::All(goals)],
            answer: Some(true),
            ints_as_floats: true,
        }));
        Ok(())
    }

    /// Issues the call of operation node `id`, written at `place`, whose
    /// arguments are computed as far as its host needs them, and pushes
    /// its answer: the answer of an identical unordered call if one was
    /// made, which is not issued again. See [`crate::operation`].
    fn issue(&mut self, id: NodeId, place: Span) {
        let program = self.program;
        let NodeKind::Operation { op, inputs } = &self.code().node(id).kind else {
            unreachable!("only an operation is issued");
        };
        let env = self.env();
        let args: Box<[LazyValue]> = inputs
            .iter()
            .map(|slot| LazyValue(env.slot(program, *slot).clone()))
            .collect();
        let operation = program.operation(*op);
        let fails = !operation.throws.is_empty();
        let answer = if operation.ordered || self.graph.issuer().is_none() {
            Lazy::operation(*op, args, place, fails)
        } else {
            let key = CallKey {
                op: *op,
                args: args
                    .iter()
                    .zip(self.graph.needs(*op))
                    .map(|(arg, need)| {
                        self.graph
                            .identities
                            .of(&arg.0, *need)
                            .expect("each argument was prepared")
                    })
                    .collect(),
            };
            self.graph
                .unordered(key, || Lazy::operation(*op, args, place, fails))
        };
        self.force_at(&answer, Some(place));
    }

    /// Issues a call of `op` with `args`, written at `place`, whose answer
    /// is being computed, and tests what the host answers against the
    /// operation's declaration.
    fn perform(&mut self, op: OpId, args: &[LazyValue], place: Span) {
        let operation = self.program.operation(op);
        let Some(issue) = self.graph.issuer() else {
            let kind = ErrorKind::NoHost {
                operation: operation.name.clone(),
            };
            self.tasks
                .push(Task::Fail(Box::new(EvalError::new(kind, place))));
            return;
        };
        let call = CallId::new();
        let line = self.order_line().clone();
        let order = operation.ordered.then(|| line.next(call));
        // While the callback answers, a run that needs what this one is
        // computing reports the call rather than waiting for the host.
        let returned = Arc::new(Settle::new());
        let calling = Calling {
            call,
            place,
            settle: returned.clone(),
        };
        self.graph.calling(self.run, Some(calling));
        let (tasks, below) = (&self.tasks, &self.below);
        let answer = issue.issue(&RawCall {
            id: call,
            op,
            operation,
            args,
            order,
            place,
            chain: &|| chain(tasks, below, place),
        });
        self.graph.calling(self.run, None);
        returned.settle(None);
        let answer = match answer {
            RawAnswer::Value(value) => Given::Value(value),
            RawAnswer::Handle(value) => {
                self.test_handle_answer(op, place, &value.0);
                return;
            }
            RawAnswer::Error(error) => Given::Error(error),
            RawAnswer::Failure(failure) => Given::Failure(failure),
            // Received as the next task. If it is not given yet, the
            // answer's work waits for it: the strand stops, and is cut, so
            // that the work is kept in the answer; or, if the call is
            // ordered, it can run ahead of it.
            RawAnswer::Pending(pending) => {
                if let Some(order) = order {
                    line.pending(order.number);
                    pending.settle().watch(Arc::downgrade(&line), order.number);
                }
                if !pending.is_settled() {
                    self.stopping = Some(RawDemand {
                        call,
                        place,
                        chain: chain(&self.tasks, &self.below, place),
                        settle: pending.settle().clone(),
                    });
                    self.ahead = order.is_some();
                }
                self.tasks.push(Task::Receive {
                    op,
                    place,
                    call,
                    pending,
                    order: order.map(|order| (Arc::downgrade(&line), order.number)),
                });
                return;
            }
        };
        if let Err(error) = self.received_answer(call, op, place, answer) {
            self.tasks.push(Task::Fail(Box::new(error)));
        }
    }

    fn received_answer(
        &mut self,
        call: CallId,
        op: OpId,
        place: Span,
        answer: Given,
    ) -> Result<(), EvalError> {
        match answer {
            Given::Failure(failure) if failure.argument_of == Some(call) => {
                Err(self.failed(place, failure))
            }
            answer => self.test_answer(op, place, answer),
        }
    }

    /// The failure of a call written at `place` whose result a host gave
    /// as `failure`, a failure of this program: the call's answer records
    /// it, and the call fails with it, keeping its trace, with the call's
    /// place added. See [`crate::RawAnswer::Failure`].
    fn failed(&mut self, place: Span, mut failure: EvalError) -> EvalError {
        record(&mut failure, TraceStep::Call(place));
        // The error remembers the failure, as one caught does, so that each
        // call that needs the answer throws it with its trace.
        let remembered = match failure.error.as_deref().filter(|_| !failure.is_abort()) {
            Some(Value::Marked(marked)) => Some(Value::Marked(Arc::new(Marked::new(
                marked.mark.clone(),
                marked.value.clone(),
                Some(Arc::new(failure.clone())),
            )))),
            _ => None,
        };
        if let Some(remembered) = remembered {
            failure.error = Some(Box::new(remembered));
        }
        self.refuse(failure)
    }

    /// Tests `answer`, the host's answer to a call of `op` written at
    /// `place`, against the operation's declaration, and goes on as
    /// [`Task::Answered`] says: a value against the type it gives, and an
    /// error, or the error of a failure, against the errors it throws, as a
    /// host that answers at once or later must keep to its declaration
    /// either way (the reviewer's ruling 2 on step 6). An abort or a
    /// failure of a program with no `Error` passes through as it is.
    fn test_answer(&mut self, op: OpId, place: Span, answer: Given) -> Result<(), EvalError> {
        let operation = self.program.operation(op);
        let throws = || RtType::union(operation.throws.clone());
        let (value, ty, error, failure) = match answer {
            Given::Value(value) => (value, operation.result.clone(), false, None),
            Given::Handle(value) => {
                let value = value
                    .take()
                    .ok_or_else(|| EvalError::new(ErrorKind::ForeignValue, place))?;
                self.test_handle_answer(op, place, &value);
                return Ok(());
            }
            Given::Error(error) => (error, throws(), true, None),
            Given::Failure(failure) if failure.is_abort() => {
                return Err(self.failed(place, failure));
            }
            Given::Failure(failure) => match failure.error.as_deref().cloned() {
                Some(error) => (error, throws(), true, Some(Box::new(failure))),
                None => return Err(self.failed(place, failure)),
            },
        };
        self.tasks.push(Task::Answered {
            op,
            place,
            error,
            failure,
        });
        self.values.push(value.clone());
        let testing = TypeTesting {
            frames: vec![TestFrame::Test(Lazy::done(value), ty)],
            answer: None,
            ints_as_floats: false,
        };
        self.test_type(Box::new(testing));
        Ok(())
    }

    fn test_handle_answer(&mut self, op: OpId, place: Span, value: &Lazy) {
        self.tasks.push(Task::TestHandleAnswer(op, place));
        self.force_at(value, Some(place));
    }

    /// Goes on after the host answered a call of `op`, written at `place`:
    /// takes whether the answer fits the declaration off the value stack,
    /// and gives the answer, which is under it, or throws it if it is an
    /// error, or fails with `failure`, if the error is a failure's. A host
    /// that broke the declaration aborts.
    fn answered(
        &mut self,
        op: OpId,
        place: Span,
        error: bool,
        failure: Option<Box<EvalError>>,
    ) -> Result<(), EvalError> {
        let fits = boolean(self.pop());
        let operation = self.program.operation(op);
        if !fits {
            let answer = self.pop().to_string();
            let answer = match answer.char_indices().nth(MAX_ANSWER_SHOWN) {
                Some((at, _)) => format!("{}…", &answer[..at]),
                None => answer,
            };
            let allowed = if error {
                (!operation.throws.is_empty())
                    .then(|| RtType::union(operation.throws.clone()).to_string().into())
            } else {
                Some(operation.result.to_string().into())
            };
            let kind = ErrorKind::BrokeDeclaration {
                operation: operation.name.clone(),
                answer: answer.into(),
                allowed,
                error,
            };
            return Err(EvalError::new(kind, place));
        }
        if !error {
            return Ok(());
        }
        let error = self.pop();
        match failure {
            Some(failure) => Err(self.failed(place, *failure)),
            None => Err(self.refuse(thrown(error, place))),
        }
    }

    /// Records `error` as the answer of the call whose answer is being
    /// computed, on the top of the task stack, and gives it, to be thrown
    /// by the call. The answer records it without failing in its own
    /// context: the call throws it in the context it is written in, as
    /// does each identical call that needs the answer later.
    fn refuse(&mut self, error: EvalError) -> EvalError {
        let Some(Task::Fill { lazy, .. }) = self.tasks.pop() else {
            unreachable!("an answer is given while it is being computed");
        };
        if let Some(Task::Restore(_)) = self.tasks.last() {
            let Some(Task::Restore(context)) = self.tasks.pop() else {
                unreachable!("looked at above");
            };
            self.context = context;
        }
        let waited = lazy.refuse(Arc::new(error.clone()));
        self.finished(waited);
        error
    }

    /// Goes on with a test of a value's type until it needs a value that
    /// is not computed, or has its answer, which it pushes.
    fn test_type(&mut self, mut testing: Box<TypeTesting>) {
        loop {
            if let Some(answer) = testing.answer.take() {
                match testing.frames.pop() {
                    None => {
                        self.values.push(Value::Bool(answer));
                        return;
                    }
                    Some(TestFrame::All(mut rest)) => match (answer, rest.pop()) {
                        (true, Some(Goal::Is(lazy, ty))) => {
                            testing.frames.push(TestFrame::All(rest));
                            testing.frames.push(TestFrame::Test(lazy, ty));
                        }
                        (
                            true,
                            Some(Goal::Implies {
                                key,
                                key_ty,
                                value,
                                value_ty,
                            }),
                        ) => {
                            testing.frames.push(TestFrame::All(rest));
                            testing.frames.push(TestFrame::Then(value, value_ty));
                            testing.frames.push(TestFrame::Test(key, key_ty));
                        }
                        (answer, _) => testing.answer = Some(answer),
                    },
                    Some(TestFrame::Any(lazy, mut rest)) => match (answer, rest.pop()) {
                        (false, Some(ty)) => {
                            testing.frames.push(TestFrame::Any(lazy.clone(), rest));
                            testing.frames.push(TestFrame::Test(lazy, ty));
                        }
                        (answer, _) => testing.answer = Some(answer),
                    },
                    Some(TestFrame::Then(lazy, ty)) => {
                        if answer {
                            testing.frames.push(TestFrame::Test(lazy, ty));
                        } else {
                            testing.answer = Some(true);
                        }
                    }
                    Some(TestFrame::Test(..)) => {
                        unreachable!("a test is made as soon as it is put")
                    }
                }
                continue;
            }
            let Some(TestFrame::Test(lazy, ty)) = testing.frames.pop() else {
                unreachable!("a test is made after each answer");
            };
            match lazy.value() {
                Some(value) => self.test_step(&mut testing, value, ty),
                None => {
                    self.tasks.push(Task::TestValue(testing, ty));
                    self.force(&lazy);
                    return;
                }
            }
        }
    }

    /// Tests `value` against `ty`: answers, or puts what it needs tested.
    fn test_step(&mut self, testing: &mut TypeTesting, value: Value, ty: RtType) {
        let program = self.program;
        let answer = |testing: &mut TypeTesting, answer: bool| testing.answer = Some(answer);
        match ty {
            RtType::Any | RtType::Param(_) => answer(testing, true),
            RtType::AnyCallable => answer(testing, matches!(value.plain_ref(), Value::Function(_))),
            RtType::StringMap(ty) => {
                let Value::Object(object) = value.plain_ref() else {
                    return answer(testing, false);
                };
                if object
                    .shape()
                    .fields()
                    .iter()
                    .any(|field| field.key.as_name().is_none())
                {
                    return answer(testing, false);
                }
                let goals = object
                    .fields()
                    .iter()
                    .rev()
                    .map(|part| Goal::Is(part.clone(), (*ty).clone()))
                    .collect();
                testing.frames.push(TestFrame::All(goals));
                answer(testing, true);
            }
            RtType::Never => answer(testing, false),
            RtType::Int => answer(testing, matches!(value.plain_ref(), Value::Int(_))),
            RtType::Float => {
                let fits = match value.plain_ref() {
                    Value::Float(_) => true,
                    Value::Int(_) => testing.ints_as_floats,
                    _ => false,
                };
                answer(testing, fits);
            }
            RtType::Bool => answer(testing, matches!(value.plain_ref(), Value::Bool(_))),
            RtType::String => answer(testing, matches!(value.plain_ref(), Value::String(_))),
            RtType::None => answer(testing, matches!(value.plain_ref(), Value::None)),
            RtType::Range => answer(testing, matches!(value.plain_ref(), Value::Range(_))),
            RtType::Bytes => answer(testing, matches!(value.plain_ref(), Value::Bytes(_))),
            RtType::Literal(literal) => answer(
                testing,
                !matches!(value, Value::Marked(_))
                    && std::mem::discriminant(&literal) == std::mem::discriminant(&value)
                    && equal(&literal, &value),
            ),
            RtType::Union(members) => {
                let lazy = Lazy::done(value);
                let mut rest: Vec<RtType> = members.iter().cloned().collect();
                rest.reverse();
                let Some(first) = rest.pop() else {
                    return answer(testing, false);
                };
                testing.frames.push(TestFrame::Any(lazy.clone(), rest));
                testing.frames.push(TestFrame::Test(lazy, first));
            }
            // A list's rest is tested last, as a list of the same type, so
            // that its items are found only as far as the test goes.
            RtType::List(element) => match value.plain_ref() {
                Value::List(list) => {
                    let rest = list
                        .rest()
                        .map(|rest| Goal::Is(rest.clone(), RtType::List(element.clone())));
                    let goals: Vec<Goal> = rest
                        .into_iter()
                        .chain(
                            list.known()
                                .iter()
                                .rev()
                                .map(|item| Goal::Is(item.clone(), (*element).clone())),
                        )
                        .collect();
                    testing.frames.push(TestFrame::All(goals));
                    answer(testing, true);
                }
                _ => answer(testing, false),
            },
            RtType::Tuple(items) => match value.plain_ref() {
                Value::List(list)
                    if list.known().len() == items.len()
                        || (list.rest().is_some() && list.known().len() < items.len()) =>
                {
                    let known = list.known().len();
                    let rest = list.rest().map(|rest| {
                        Goal::Is(rest.clone(), RtType::Tuple(items[known..].to_vec().into()))
                    });
                    let goals: Vec<Goal> = rest
                        .into_iter()
                        .chain(
                            list.known()
                                .iter()
                                .zip(items.iter())
                                .rev()
                                .map(|(item, ty)| Goal::Is(item.clone(), ty.clone())),
                        )
                        .collect();
                    testing.frames.push(TestFrame::All(goals));
                    answer(testing, true);
                }
                _ => answer(testing, false),
            },
            RtType::Object(object_ty) => {
                let Value::Object(object) = value.plain_ref() else {
                    return answer(testing, false);
                };
                let mut goals: Vec<Goal> = Vec::new();
                for (key, _, ty) in &object_ty.fields {
                    match object.shape().position(key) {
                        Some(at) => goals.push(Goal::Is(object.fields()[at].clone(), ty.clone())),
                        None => return answer(testing, false),
                    }
                }
                // Each other field a type for them takes must be of its
                // type.
                for (name, field) in object.shape().fields().iter().zip(object.fields()) {
                    if object_ty
                        .fields
                        .iter()
                        .any(|(key, _, _)| key.same(&name.key))
                    {
                        continue;
                    }
                    for (key, ty) in &object_ty.rests {
                        goals.push(Goal::Implies {
                            key: Lazy::done(name.key.to_value()),
                            key_ty: key.clone(),
                            value: field.clone(),
                            value_ty: ty.clone(),
                        });
                    }
                }
                goals.reverse();
                testing.frames.push(TestFrame::All(goals));
                answer(testing, true);
            }
            RtType::Callable(callable) => answer(
                testing,
                matches!(value.plain_ref(), Value::Function(function)
                    if program.body(function.body()).shape().is_some_and(|own| own.fits(&callable.shape))),
            ),
            RtType::Named(named) => {
                let def = program.type_def(named.def);
                match &def.kind {
                    TypeDefKind::Alias => {
                        testing
                            .frames
                            .push(TestFrame::Test(Lazy::done(value), program.payload(&named)));
                    }
                    TypeDefKind::Distinct(mark) | TypeDefKind::Member { mark, .. } => {
                        match under_mark(&value, mark) {
                            Some(inner) => testing
                                .frames
                                .push(TestFrame::Test(Lazy::done(inner.clone()), program.payload(&named))),
                            None => answer(testing, false),
                        }
                    }
                    TypeDefKind::Enum(family) => answer(
                        testing,
                        value.marks().any(|mark| {
                            matches!(&mark.id, crate::value::MarkId::Member { family: of, .. } if of == family)
                        }),
                    ),
                    // A host's value, which has no payload to test.
                    TypeDefKind::Extern(mark) => answer(
                        testing,
                        matches!(value.plain_ref(), Value::Extern(host) if host.mark().id == *mark),
                    ),
                }
            }
            RtType::Implicit(member) => match under_mark(&value, &member.mark) {
                Some(inner) => testing.frames.push(TestFrame::Test(
                    Lazy::done(inner.clone()),
                    member.payload.clone(),
                )),
                None => answer(testing, false),
            },
            RtType::Type(bound) => answer(
                testing,
                matches!(&value, Value::Type(ty) if program.type_fits(ty, &bound)),
            ),
            RtType::Exact(exact) => answer(
                testing,
                matches!(&value, Value::Type(ty) if program.same_type(ty, &exact)),
            ),
        }
    }

    /// Starts the loop node `id`.
    fn loop_start(&mut self, id: NodeId) {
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
                (Iterate::Range, Value::Range(range)) => Items::Range {
                    next: range.start.expect("the checker guarantees a start"),
                    end: range.end.expect("the checker guarantees an end"),
                    inclusive: range.inclusive,
                },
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
        let carried = node
            .initial
            .iter()
            .map(|slot| env.slot(program, *slot).clone())
            .collect();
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
            collected: Vec::new(),
            returned: None,
        })));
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
                vec![Some(state.clone())],
                span,
                self.context.clone(),
                true,
            );
            self.tasks.push(Task::LoopPulled(looping));
            self.force_later(call);
            return;
        }
        let inputs = match looping.items.next(self.program) {
            Ok(Some(inputs)) => inputs,
            Ok(None) => {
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
        self.loop_iterate(looping, inputs);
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
        let inputs = if *positions {
            let position =
                Int::from(i64::try_from(position).expect("loops run fewer than 2 ** 63 times"));
            vec![Lazy::done(Value::Int(position)), item]
        } else {
            vec![item]
        };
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
        self.loop_iterate(looping, inputs);
    }

    /// Runs an iteration of `looping` given `inputs` for its item.
    fn loop_iterate(&mut self, looping: Box<Looping>, mut inputs: Vec<Lazy>) {
        let program = self.program;
        let fragment = self.env().fragment;
        let NodeKind::Loop(node) = &self.code().node(looping.id).kind else {
            unreachable!("only a loop runs iterations");
        };
        inputs.extend(looping.carried.iter().cloned());
        let inputs = inputs.into_iter().map(Some).collect();
        let (slots, env) = run(
            program,
            fragment,
            node.body,
            inputs,
            &looping.outer,
            &self.context,
        );
        // The iteration's slots are kept until its exit says which of them
        // the loop goes on with; then only what refers to them keeps them.
        self.tasks.push(Task::LoopExit(looping, slots));
        self.tasks.push(Task::Leave);
        self.tasks.push(Task::Eval(node.control));
        self.envs.push(env);
    }

    /// Goes on after an iteration whose slots are `slots`, and whose exit
    /// is on the top of the value stack.
    fn loop_exit(&mut self, mut looping: Box<Looping>, slots: &[Lazy]) {
        let NodeKind::Loop(node) = &self.code().node(looping.id).kind else {
            unreachable!("only a loop runs iterations");
        };
        let index = int(self.pop())
            .to_i64()
            .and_then(|index| usize::try_from(index).ok())
            .expect("the checker gives exits small indexes");
        let exit = &node.exits[index];
        looping.carried = exit
            .carried
            .iter()
            .map(|slot| slots[slot.index()].clone())
            .collect();
        if let Some(value) = exit.value {
            let value = slots[value.index()].clone();
            if exit.kind == ExitKind::Return {
                looping.returned = Some(value);
            } else {
                looping.collected.push(value);
            }
        }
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
        let mut fields = looping.carried;
        if node.collect {
            fields.push(Lazy::done(Value::List(List::new(looping.collected))));
        }
        if node.returns {
            fields.push(Lazy::done(Value::Bool(looping.returned.is_some())));
            fields.push(looping.returned.unwrap_or_else(|| Lazy::done(Value::None)));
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

    /// Pushes the item of a list that node `id` indexes.
    fn get_item(&mut self, id: NodeId) -> Result<(), EvalError> {
        let NodeKind::Index(_, _, index_node) = self.code().node(id).kind else {
            unreachable!("only an index gets an item");
        };
        let index = int(self.pop());
        let Value::List(list) = self.pop().plain() else {
            unreachable!("the checker guarantees a list");
        };
        let need = Some(self.code().node(id).span);
        if list.rest().is_some() {
            // Reached as far as the item, or to the end for a position
            // counted from it.
            let target = index
                .to_i64()
                .filter(|index| *index >= 0)
                .map_or(usize::MAX, |index| {
                    usize::try_from(index).unwrap_or(usize::MAX)
                });
            let restore = vec![Value::List(list.clone()), Value::Int(index.clone())];
            if !self.reached(&list, target, restore, Task::GetItem(id)) {
                return Ok(());
            }
            if list.finished().is_none() {
                let item = list.lazy_item(target).expect("reached as far as the item");
                self.force_at(&item.0, need);
                return Ok(());
            }
        }
        let items = list.finished().expect("its end was reached");
        let Some(at) = position(&index, items.len()) else {
            return Err(EvalError::new(
                ErrorKind::IndexOutOfRange {
                    index,
                    sequence: Sequence::List,
                    len: items.len(),
                },
                self.code().node(index_node).span,
            ));
        };
        self.force_at(&items[at], need);
        Ok(())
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
                self.begin_computing(lazy, need);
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
                let value = lazy.computed().expect("a value is set before it is done");
                self.values.push(value.clone());
            }
            // A value that failed fails again, where it was made.
            State::Failed(error) => {
                let error = error.clone();
                drop(state);
                self.tasks
                    .push(Task::Rethrow(error, lazy.context().clone()));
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
                self.begin_computing(lazy, need);
                self.perform(op, &args, place);
            }
            State::HostCall {
                callable,
                args,
                span,
            } => {
                let (callable, args, span) = (
                    callable.take().expect("the call has a target"),
                    std::mem::take(args),
                    *span,
                );
                *state = State::running(span, self.run);
                drop(state);
                self.begin_computing(lazy, need);
                self.tasks.push(Task::CallFromHost(args, span));
                self.force(&callable);
            }
            State::Rest(making) => {
                // A step holds only shared handles, so it is cheap to copy.
                let making = (**making).clone();
                *state = State::running(making.span, self.run);
                drop(state);
                self.begin_computing(lazy, need);
                self.tasks
                    .push(Task::Rest(Box::new(lists::RestWork::new(making))));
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
                // The environment goes to the code that computes the value,
                // and is let go of once it has.
                *state = State::running(code.node(initializer).span, self.run);
                drop(state);
                #[cfg(test)]
                self.graph.began();
                self.begin_computing(lazy, need);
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
                self.begin_computing(lazy, need);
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
                self.begin_computing(lazy, need);
                self.tasks.push(Task::Bind(object));
                self.tasks.push(Task::Force(source));
            }
            State::Call {
                function,
                inputs,
                span,
            } => {
                let function = function.clone();
                let inputs = std::mem::take(inputs);
                let span = *span;
                *state = State::running(span, self.run);
                drop(state);
                #[cfg(any(test, feature = "count-cells"))]
                crate::lazy::count::call_begun();
                self.begin_computing(lazy, need);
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
                    match self.follow(Wait::Value(lazy.clone())) {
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
                        Err((call, settle, place, pieces)) => {
                            self.tasks.push(Task::Resume(lazy.clone(), need, self.step));
                            // The piece followed last is the top of the work.
                            self.found = pieces.into_iter().rev().flatten().collect();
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
    /// the call is written, and what each piece followed says of where it
    /// is ([`marks`]), the first followed first.
    fn follow(&self, mut wait: Wait) -> Result<Vec<Lazy>, FollowedTo> {
        let mut pieces = Vec::new();
        let mut passed = Vec::new();
        loop {
            let lazy = match wait {
                Wait::Result {
                    call,
                    pending,
                    place,
                    ..
                } => {
                    if pending.is_settled() {
                        return Ok(passed);
                    }
                    return Err((call, pending.settle().clone(), place, pieces));
                }
                Wait::Value(lazy) => lazy,
            };
            if lazy.computed().is_some() {
                return Ok(passed);
            }
            let state = lazy.lock();
            let work = match &*state {
                State::Suspended { work, .. } => work,
                _ => return Ok(passed),
            };
            pieces.push(marks(&work.tasks).collect::<Vec<_>>());
            let next = waits_for(work);
            drop(state);
            passed.push(lazy);
            match next {
                Some(next) => wait = next,
                None => return Ok(passed),
            }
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

    fn eval(&mut self, id: NodeId) {
        let code = self.code();
        let kind = &code.node(id).kind;
        match kind {
            NodeKind::Const(value) => self.values.push(value.clone()),
            NodeKind::Load(slot) => {
                let lazy = self.env().slot(self.program, *slot).clone();
                self.force_at(&lazy, Some(code.node(id).span));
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
                let env = self.env();
                let mut computing = Vec::new();
                for (slot, need) in inputs.iter().zip(self.graph.needs(*op)).rev() {
                    let lazy = env.slot(self.program, *slot).clone();
                    computing.extend(prepare(lazy, *need));
                }
                self.tasks.extend(computing);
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
            &NodeKind::Builtin(builtin, value) => {
                self.tasks.push(Task::Apply(id));
                if builtin.need(0) == Need::Complete {
                    self.tasks.push(Task::Complete);
                }
                self.tasks.push(Task::Eval(value));
            }
            NodeKind::BuiltinMany(builtin, arguments) => {
                self.tasks.push(Task::Apply(id));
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
            &NodeKind::TestType { value, ty } => {
                self.tasks.push(Task::TestType);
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
        let activation = Activation::start(self.context.clone());
        let context = Some(activation.clone());
        let (_, env) = run(program, fragment, node.body, Vec::new(), &outer, &context);
        self.tasks.push(Task::TryEnd(Box::new(TryFrame {
            activation: activation.clone(),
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
            &NodeKind::Index(Sequence::String, _, index_node) => {
                let index = int(self.pop());
                let text = string(self.pop());
                let len = text.chars().count();
                match position(&index, len).and_then(|at| text.chars().nth(at)) {
                    Some(c) => Ok(Value::String(c.to_string().into())),
                    None => Err(EvalError::new(
                        ErrorKind::IndexOutOfRange {
                            index,
                            sequence: Sequence::String,
                            len,
                        },
                        code.node(index_node).span,
                    )),
                }
            }
            &NodeKind::Slice(sequence, _, range_node) => {
                let Value::Range(range) = self.pop().plain() else {
                    unreachable!("the checker guarantees a range");
                };
                let base = self.pop().plain();
                // A list whose length is not known has been reached as far
                // as the slice takes: see `apply_waits`.
                if let Value::List(list) = &base
                    && list.finished().is_none()
                {
                    let start = range.start.as_ref().map_or(Some(0), |start| {
                        start.to_i64().and_then(|start| usize::try_from(start).ok())
                    });
                    let start = start.expect("a bound from the end reaches the end");
                    return Ok(Value::List(match &range.end {
                        None => lists::items_from(list, start),
                        Some(end) => {
                            let end = end
                                .to_i64()
                                .and_then(|end| usize::try_from(end).ok())
                                .expect("a bound from the end reaches the end");
                            lists::items_between(list, start, end + usize::from(range.inclusive))
                        }
                    }));
                }
                let len = match &base {
                    Value::List(list) => list.len().expect("checked above"),
                    Value::String(text) => text.chars().count(),
                    _ => unreachable!("the checker guarantees a list or a string"),
                };
                let Some((from, to)) = slice_bounds(&range, len) else {
                    return Err(EvalError::new(
                        ErrorKind::SliceOutOfRange {
                            range: Box::new(range),
                            sequence,
                            len,
                        },
                        code.node(range_node).span,
                    ));
                };
                Ok(match base {
                    Value::List(list) => Value::List(list.slice(from, to)),
                    Value::String(text) => Value::String(
                        text.chars()
                            .skip(from)
                            .take(to - from)
                            .collect::<String>()
                            .into(),
                    ),
                    _ => unreachable!("checked above"),
                })
            }
            // Only the fields the object's type lists, each function bound
            // to the object it was taken from, as a conversion binds it.
            NodeKind::View { filter, .. } => {
                let value = self.pop();
                let Value::Object(object) = value.plain_ref() else {
                    unreachable!("the checker guarantees an object");
                };
                if object
                    .shape()
                    .kept_whole(filter, |key| finds(program, filter, key))
                {
                    return Ok(value);
                }
                let names = object.shape().fields();
                let original = Lazy::done(Value::Object(object.clone()));
                let (names, fields): (Vec<FieldName>, Vec<Lazy>) = names
                    .iter()
                    .zip(object.fields())
                    .filter(|(name, _)| finds(program, filter, &name.key))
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
                arith(op, kind, left, right).map_err(|error| {
                    // Point at the operand at fault where there is one.
                    let at = match error {
                        ArithError::DivisionByZero | ArithError::NegativeIntExponent => rhs,
                        _ => id,
                    };
                    fail(error, at)
                })
            }
            &NodeKind::Compare(op, kind, _, _) => {
                let right = self.pop();
                let left = self.pop();
                Ok(Value::Bool(compare(op, kind, &left, &right)))
            }
            NodeKind::Interpolate { texts, values } => {
                let parts = self.values.split_off(self.values.len() - values.len());
                let mut text = texts[0].to_string();
                for (value, after) in parts.iter().zip(&texts[1..]) {
                    text.push_str(
                        &value
                            .to_text()
                            .expect("the checker guarantees a value with text"),
                    );
                    text.push_str(after);
                }
                Ok(Value::String(text.into()))
            }
            NodeKind::Join(JoinKind::String, ..) => {
                let right = string(self.pop());
                let left = string(self.pop());
                Ok(Value::String(format!("{left}{right}").into()))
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
        let other = move || {
            // It cuts as this one does, but hands nothing on, which would
            // nest the strands on this thread's stack. Its ordered calls are
            // this run's, so it numbers them on this run's line. One that
            // stops, waiting for a host, leaves its work in the values, as
            // a run's helpers do, for this strand to take up.
            let mut machine = Machine::resume(graph, strand, line, true);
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
    fn help(&self, needed: Vec<Needed>) {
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
            let mut machine = Machine::needing(self.graph, wanted, self.line.clone());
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
        match catcher(step.context()).cloned() {
            Some(activation) => activation.steps().push(step, need),
            None => {
                if let Some(entry) = entry {
                    entry.push(step, need);
                } else {
                    self.line.steps().push(step, need);
                }
            }
        }
    }

    /// The main line the ordered calls the strand issues now are numbered
    /// on: the entry's, while it computes the entry's work, whichever run
    /// it is a strand of; otherwise its run's.
    fn order_line(&self) -> &Arc<Line> {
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
                Awaiter::Run => self.line.steps(),
                Awaiter::Entry(steps) => steps,
                Awaiter::Try(activation) => activation.steps(),
            };
            awaited.extend(
                steps
                    .peek()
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
                State::Failed(_) | State::Refused(_) => return true,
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
        for (step, need, _) in self.awaited(true) {
            let Err((call, settle, place, pieces)) = self.follow(Wait::Value(step)) else {
                continue;
            };
            if demands.iter().any(|known| known.call == call) {
                continue;
            }
            // The piece followed last is the top of the work.
            let steps = pieces
                .into_iter()
                .rev()
                .flatten()
                .filter_map(|mark| mark.step());
            let chain = chain_of(place, steps.chain(need.map(TraceStep::Value)));
            demands.push(RawDemand {
                call,
                place,
                chain,
                settle,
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
    fn give_up(&mut self, at: usize, error: &EvalError) {
        while self.tasks.len() > at {
            match self.tasks.pop().expect("there are more than `at`") {
                Task::Fill { lazy, .. } => {
                    let waited = lazy.fail(&mut error.clone(), |_| {});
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
                Task::TryEnd(frame) => {
                    frame.activation.finish();
                    drop(frame.activation.steps().take());
                }
                Task::Unwinding(unwinding) => {
                    unwinding.frame.activation.finish();
                    drop(unwinding.frame.activation.steps().take());
                }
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
    args: impl ExactSizeIterator<Item = Option<Lazy>>,
) -> Vec<Option<Lazy>> {
    let body = program.body(function.body());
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
    inputs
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
    let code = program.fragment(fragment).body(body);
    debug_assert_eq!(inputs.len(), code.input_count(), "an input for each");
    let outer_captures = code.outer_captures();
    let mut slots: Vec<Lazy> = Vec::with_capacity(code.slot_count());
    // An input left out holds a placeholder until its default is made.
    let mut missing: Vec<(usize, Slot)> = Vec::new();
    for (index, input) in inputs.into_iter().enumerate() {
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
    for index in code.input_count()..code.slot_count() {
        let slot = Slot::new(index);
        let env = capture(code.captures(slot), &slots, outer_captures, outer);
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
    let env = Env {
        fragment,
        body,
        code: Code::Entry,
        values: capture(code.entry_captures(), &slots, outer_captures, outer),
    };
    (slots.into_boxed_slice(), env)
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
        (Coercion::Recursive(_) | Coercion::Union(_), value) => value,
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
        (Coercion::Recursive(index), value) => {
            // An object this conversion made already has its type.
            if let Value::Object(object) = &value
                && object.converted() == Some(*index)
            {
                return Ok(value);
            }
            return Ok(
                match convert(program, program.coercion(*index), value, span, context)? {
                    Value::Object(object) => Value::Object(object.mark_converted(*index)),
                    other => other,
                },
            );
        }
        (Coercion::Float, Value::Int(value)) => {
            let value = value
                .to_f64()
                .map_err(|kind| EvalError::new(kind.into(), span))?;
            Value::Float(Float::new(value).expect("conversion gives a finite float"))
        }
        (
            Coercion::Object {
                shape,
                fields,
                rests,
            },
            Value::Object(object),
        ) => {
            let mut lazies: Vec<Lazy> = shape
                .fields()
                .iter()
                .zip(fields)
                .enumerate()
                .map(|(hint, (name, field))| {
                    let hint = u32::try_from(hint).expect("fewer than 2 ** 32 fields");
                    let index = field_index(&object, &name.key, hint)
                        .expect("the checker guarantees the field");
                    let lazy = object.fields()[index].clone();
                    match field {
                        // A function in the object keeps reading the object
                        // it is taken from.
                        Some(field) if matches!(**field, Coercion::Method) => Lazy::bind(
                            lazy,
                            Lazy::done(Value::Object(object.clone())),
                            span,
                            context.clone(),
                        ),
                        Some(field) => coerce(program, lazy, field, span, context),
                        None => lazy,
                    }
                })
                .collect();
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
    let fails = coercion_fails(program, coercion, &mut Vec::new());
    Lazy::coerce(source, coercion.clone(), span, context.clone(), fails)
}

/// Whether converting a value with `coercion` can fail: whether it can
/// convert an integer to a float, which fails for one too large. `seen`
/// holds the conversions of the table already looked at.
fn coercion_fails(program: &Program, coercion: &Coercion, seen: &mut Vec<u32>) -> bool {
    match coercion {
        Coercion::Float => true,
        Coercion::Method => false,
        Coercion::Object { fields, rests, .. } => {
            fields
                .iter()
                .flatten()
                .any(|field| coercion_fails(program, field, seen))
                || rests
                    .iter()
                    .filter_map(|rest| rest.coercion.as_ref())
                    .any(|rest| coercion_fails(program, rest, seen))
        }
        Coercion::List(item) => coercion_fails(program, item, seen),
        Coercion::Tuple(items) => items
            .iter()
            .flatten()
            .any(|item| coercion_fails(program, item, seen)),
        Coercion::Union(members) => members
            .iter()
            .any(|member| coercion_fails(program, member, seen)),
        Coercion::Recursive(index) => {
            if seen.contains(index) {
                return false;
            }
            seen.push(*index);
            coercion_fails(program, program.coercion(*index), seen)
        }
        Coercion::Keep(converted) => converted
            .iter()
            .any(|(_, coercion)| coercion_fails(program, coercion, seen)),
        Coercion::Plain(inner) => inner
            .as_ref()
            .is_some_and(|inner| coercion_fails(program, inner, seen)),
    }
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
        argument_of: None,
    }
}

fn host_call_error(place: Span, detail: &str) -> EvalError {
    EvalError::new(ErrorKind::HostCall(detail.into()), place)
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

/// Where a chain of work waiting ends, when it ends at a result not
/// given: see [`Machine::follow`].
type FollowedTo = (CallId, Arc<Settle>, Span, Vec<Vec<Mark>>);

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

/// The value under the mark `id` that `value` carries, if it carries it.
fn under_mark<'v>(value: &'v Value, id: &crate::value::MarkId) -> Option<&'v Value> {
    let mut value = value;
    while let Value::Marked(marked) = value {
        if marked.mark.id == *id {
            return Some(&marked.value);
        }
        value = &marked.value;
    }
    None
}

/// Where the field `name` is in `object`, looking first at `hint`.
fn field_index(object: &Object, key: &Key, hint: u32) -> Option<usize> {
    let fields = object.shape().fields();
    let hint = hint as usize;
    if fields.get(hint).is_some_and(|field| field.key.same(key)) {
        return Some(hint);
    }
    fields.iter().position(|field| field.key.same(key))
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
        Value::Range(range) if !positions && range.start.is_some() && range.end.is_some() => {
            Items::Range {
                next: range.start.expect("checked above"),
                end: range.end.expect("checked above"),
                inclusive: range.inclusive,
            }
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

fn arith(op: ArithOp, kind: NumKind, left: Value, right: Value) -> Result<Value, ArithError> {
    if kind == NumKind::Int {
        let (a, b) = (int(left), int(right));
        if op == ArithOp::Div {
            let quotient = a.div(&b)?;
            return Ok(Value::Float(
                Float::new(quotient).expect("division gives a finite float"),
            ));
        }
        let result = match op {
            ArithOp::Add => a.add(&b),
            ArithOp::Sub => a.sub(&b),
            ArithOp::Mul => a.mul(&b),
            ArithOp::FloorDiv => a.floor_div(&b),
            ArithOp::Rem => a.rem(&b),
            ArithOp::Pow => a.pow(&b),
            ArithOp::Div => unreachable!("handled above"),
        };
        return result.map(Value::Int);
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
        (TypeTest::Int, Value::Int(_))
        | (TypeTest::Float, Value::Float(_))
        | (TypeTest::Bool, Value::Bool(_))
        | (TypeTest::String, Value::String(_))
        | (TypeTest::None, Value::None)
        | (TypeTest::List, Value::List(_))
        | (TypeTest::Range, Value::Range(_))
        | (TypeTest::Bytes, Value::Bytes(_))
        | (TypeTest::Object, Value::Object(_)) => true,
        // Only a value of the literal's own kind: `1` is not `1.0`.
        (TypeTest::Literal(literal), value) => {
            std::mem::discriminant(literal) == std::mem::discriminant(value)
                && equal(literal, value)
        }
        _ => false,
    }
}

/// Whether two values other than lists, objects, marked values and types
/// are equal: see [`equal`].
pub(crate) fn values_equal(left: &Value, right: &Value) -> bool {
    equal(left, right)
}

/// Whether two values other than lists are equal. An integer equals a
/// float of the same value; values of different kinds are never equal.
fn equal(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Int(a), Value::Int(b)) => a == b,
        (Value::Float(a), Value::Float(b)) => a.get() == b.get(),
        (Value::Int(a), Value::Float(b)) | (Value::Float(b), Value::Int(a)) => {
            a.cmp_f64(b.get()) == Ordering::Equal
        }
        (Value::Bool(a), Value::Bool(b)) => a == b,
        (Value::String(a), Value::String(b)) => a == b,
        (Value::Bytes(a), Value::Bytes(b)) => a == b,
        (Value::None, Value::None) => true,
        (Value::Function(a), Value::Function(b)) => a.same(b),
        (Value::Extern(a), Value::Extern(b)) => a.same(b),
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
    fn a_task_is_no_larger_than_before_several_strands() {
        // Every value computed pushes a `Fill`, and every node evaluated a
        // task: a larger task costs every program. 112 bytes at `56a8c66`.
        assert!(std::mem::size_of::<Task>() <= 112);
    }

    #[test]
    fn a_lazy_values_state_is_no_larger_than_before_cycles_failed_as_one() {
        // Every lazy value holds one: 48 bytes at `0b0ccda`.
        assert!(std::mem::size_of::<State>() <= 48);
    }
}
