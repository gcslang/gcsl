//! Values that are computed when first needed.
//!
//! Every binding and every field holds a [`Lazy`]: the value, if it has
//! been computed, or what computes it, if not. This is the language's first
//! kind of future. Unordered code is lazy, so a value nobody needs is never
//! computed, and a value needed many times is computed once.
//!
//! # What a pending value keeps
//!
//! A pending lazy value fills a slot of a run of a body, and its slot's
//! initializer computes it. The initializer reads other slots: earlier ones
//! of the same run, and those of the runs around it. A pending value holds
//! exactly those slots' lazy values, its environment, and nothing else: not
//! the run's other slots, and no frame. The program lists, for each slot,
//! which slots its initializer can read; see [`Body::captures`].
//!
//! So lazy values never form a cycle. A slot's initializer reads only
//! slots made before it, and a computed value holds only lazy values that
//! existed when it was computed, so every lazy value refers only to older
//! ones. Reference counting therefore frees each lazy value as soon as
//! nothing can still need it, however long the program runs: a loop's
//! iteration leaves behind only the values something still refers to, and
//! a value, once computed, lets go of its environment.
//!
//! A program is made of fragments, and code reads a top-level value of
//! another fragment through a global, which the evaluation's table holds
//! and nothing captures: see [`crate::ir`]. So a pending value holds only
//! slots of its own fragment. The checker orders every top-level value of
//! the program, across fragments as within one, so that each reads only
//! values before it: two that each need the other are reported. So a
//! global's value holds only lazy values of globals before it, and those
//! made while it was computed, and the argument above holds for the whole
//! program. The table keeps each global's lazy value until the evaluation
//! ends, as a root slot read by code that runs to the end would be.
//!
//! A pending value can also be a value converted to a type, a call made
//! in place whose result nothing has needed yet, or a function in an
//! object to be bound to its object: each holds only values that existed
//! when it was made, and a function value holds only the values its body
//! reads, never itself, so the argument above still holds.
//!
//! Lazy values can still form long chains, as a loop's carried values do,
//! each holding the one before. Dropping one takes the chain apart without
//! recursing; see [`dismantle`].
//!
//! # Where a value's failure is handled
//!
//! A failure is handled where its code is written, however late the value
//! is computed. So each lazy value records its context: the `try` that was
//! running where it was made, as an [`Activation`], or none at the top
//! level. Its code runs in that context whenever it is computed, and a
//! failure in it goes to the innermost `try` of that context that is still
//! running. A `try` that was running where a value was made, and has
//! since finished, cannot take it; the `try` around that one can.
//!
//! A value whose computation fails remembers its failure: needing it again
//! gives the same error.
//!
//! # Reading a value threads share
//!
//! The values of a program's graph are shared by the requests made into
//! it, on many threads. A computed value is read without taking its lock,
//! as one load with no write to it, so that threads reading the values
//! they share do not contend for them: on twelve threads, reading a graph
//! one shares takes as long as reading a graph of one's own. Its lock is
//! taken to compute it, and to wait for another thread computing it. See
//! `docs/design/effects-and-requests.md`, "The cost of sharing values
//! between threads", for what this costs and what was measured.
//!
//! [`Body::captures`]: crate::ir::Body::captures

use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};

use gcsl2_diagnostics::Span;

use crate::error::{EvalError, TraceStep};
use crate::identity::Hash;
use crate::ir::{BodyId, Coercion, FragmentId, OpId, Program, Slot, SlotRef};
use crate::operation::{LazyValue, Need};
use crate::value::{Function, Value};

/// A run of a `try`'s body: where failures in the code it runs go while
/// it is running. Or a run of a call of the library from the author's
/// code, which catches nothing, and is where the values the library makes
/// in it were made: see [`Activation::entering`].
#[derive(Debug)]
pub(crate) struct Activation {
    /// The context the `try` itself ran in.
    parent: Context,
    /// Whether the `try` is still running, so that it can catch.
    active: AtomicBool,
    /// The running frame owns its outstanding steps. Each step may keep
    /// this activation alive, even after an abort or an abandoned run.
    /// A strong reference here would keep them all alive in a cycle.
    steps: Weak<Steps>,
    /// The call of the library from the author's code it is a run of, if
    /// it is one.
    entered: Option<TraceStep>,
}

/// Steps of ordered code set aside while an ordered call in each was
/// pending, so that the code after them went on: what a `try`, or a run,
/// waits for before it finishes, in the order they were set aside, each
/// with the code that needed it. See [`crate::eval`], "Ordered calls".
#[derive(Debug, Default)]
pub(crate) struct Steps {
    /// Whether there are any, read without the lock.
    any: AtomicBool,
    list: Mutex<Vec<(Lazy, Option<Span>)>>,
}

impl Steps {
    /// Adds the steps that are still held here, without taking them.
    pub(crate) fn dependencies(&self, values: &mut Vec<Lazy>) {
        values.extend(self.lock().iter().map(|(step, _)| step.clone()));
    }
    /// Adds `step`, which the code at `need` needed.
    pub(crate) fn push(&self, step: Lazy, need: Option<Span>) {
        let mut list = self.lock();
        list.push((step, need));
        self.any.store(true, Ordering::Release);
    }

    /// Every step, the first set aside first, without taking them.
    pub(crate) fn peek(&self) -> Vec<(Lazy, Option<Span>)> {
        if !self.any.load(Ordering::Acquire) {
            return Vec::new();
        }
        self.lock().clone()
    }

    /// Takes every step, the first set aside first.
    pub(crate) fn take(&self) -> Vec<(Lazy, Option<Span>)> {
        if !self.any.load(Ordering::Acquire) {
            return Vec::new();
        }
        let mut list = self.lock();
        self.any.store(false, Ordering::Release);
        std::mem::take(&mut *list)
    }

    fn lock(&self) -> MutexGuard<'_, Vec<(Lazy, Option<Span>)>> {
        // Held only to add or take, which cannot panic, so never poisoned.
        self.list.lock().expect("a list of steps is never poisoned")
    }
}

/// Where code runs: in a run of a `try`'s body, or, if `None`, at the top
/// level, where nothing catches.
pub(crate) type Context = Option<Arc<Activation>>;

impl Activation {
    /// A run of a `try`'s body that the code running in `parent` starts.
    pub(crate) fn start(parent: Context, steps: Option<&Arc<Steps>>) -> Arc<Self> {
        Arc::new(Self {
            parent,
            active: AtomicBool::new(true),
            steps: steps.map(Arc::downgrade).unwrap_or_default(),
            entered: None,
        })
    }

    /// A run of `call`, a call of the library made in the author's code,
    /// that the code running in `parent` starts. It catches nothing, so a
    /// failure goes past it as if it were not there; but a value the
    /// library makes in it holds it, so that where the library made a
    /// value is known when the value fails after the call has returned:
    /// see [`entered_outside`].
    pub(crate) fn entering(parent: Context, call: TraceStep) -> Arc<Self> {
        Arc::new(Self {
            parent,
            active: AtomicBool::new(false),
            steps: Weak::new(),
            entered: Some(call),
        })
    }

    /// The context the `try` ran in.
    pub(crate) fn parent(&self) -> &Context {
        &self.parent
    }

    /// The steps it waits for, while its frame still owns them.
    pub(crate) fn steps(&self) -> Option<Arc<Steps>> {
        self.steps.upgrade()
    }

    /// Records that the `try` has finished, so that it catches nothing
    /// more.
    pub(crate) fn finish(&self) {
        self.active.store(false, Ordering::Relaxed);
    }

    fn is_active(&self) -> bool {
        self.active.load(Ordering::Relaxed)
    }
}

/// The `try` that catches a failure in code that runs in `context`: the
/// innermost one of it that is still running, if any.
pub(crate) fn catcher(context: &Context) -> Option<&Arc<Activation>> {
    let mut context = context.as_ref();
    while let Some(activation) = context {
        if activation.is_active() {
            return Some(activation);
        }
        context = activation.parent.as_ref();
    }
    None
}

/// The call of the library from the author's code in which a value made in
/// `made` was made, the innermost, if the code running in `needing`,
/// which needs the value, is not inside that call: a step of the trace of
/// the value's failure, which the call's own step is not, since the call
/// returned before the value was computed. A failure in the library is
/// reported at the author's call it arose in (the language design,
/// section 13), and a value the library makes lazily, as a list `sort`
/// gives, is computed once its call has returned.
pub(crate) fn entered_outside(made: &Context, needing: &Context) -> Option<TraceStep> {
    let mut context = made.as_ref();
    while let Some(activation) = context {
        if let Some(call) = activation.entered {
            return (!within(needing, activation)).then_some(call);
        }
        context = activation.parent.as_ref();
    }
    None
}

/// Whether code running in `context` runs inside `activation`'s `try`.
pub(crate) fn within(context: &Context, activation: &Arc<Activation>) -> bool {
    let mut context = context.as_ref();
    while let Some(inner) = context {
        if Arc::ptr_eq(inner, activation) {
            return true;
        }
        context = inner.parent.as_ref();
    }
    false
}

/// A value that may not be computed yet. Clones share it: computing one
/// computes them all.
#[derive(Clone)]
pub(crate) struct Lazy(Arc<Cell>);

type Contents = Mutex<Vec<(Need, Hash)>>;

/// What a cell's lock guards: how its value is computed, until it has
/// been, and what is known of how the value was made.
struct Locked {
    state: State,
    made: Made,
}

/// What is known of how a value was made: see
/// [`crate::value_identity`].
pub(crate) enum Made {
    /// Nothing yet: it is found from the state when it is asked for.
    Unknown,
    /// Made by ordered code: the `u64`th value of its graph to be so, with
    /// an identity of its own, which is found when it is asked for.
    Unique(u64),
    /// Its recipe, kept from when it was computed, until its fingerprint
    /// is asked for.
    Kept(Kept),
    /// Its fingerprint.
    Hash(Hash),
}

/// The recipe of a value being computed or computed, kept so that its
/// fingerprint can be found when it is asked for: what its state held
/// before computing it took it.
pub(crate) enum Kept {
    /// The loaded file's result.
    Entry,
    /// A slot's value, from its initializer and the values it reads.
    Slot {
        fragment: FragmentId,
        body: BodyId,
        slot: Slot,
        env: Captured,
    },
    /// A value converted: common in typed code, so kept without a box.
    Coerce {
        source: Option<Lazy>,
        coercion: Arc<Coercion>,
    },
    /// A list's rest needs only the step for identity, not the span or
    /// another allocation to wrap it in a State.
    Rest(Option<Box<crate::rest::Step>>),
    /// `map`, `filter` and iterator pulls usually need a function and
    /// one argument. Keep both here without a State or an argument buffer.
    UnaryCall {
        function: Function,
        input: Option<Lazy>,
    },
    /// Another recipe, as its state held it: a call, a binding or an
    /// operation's answer.
    Other(Box<State>),
}

/// The deepest of `inputs`' depths: see [`Lazy::depth`].
fn deepest<'a>(inputs: impl Iterator<Item = &'a Lazy>) -> u32 {
    inputs.map(Lazy::depth).max().unwrap_or(0)
}

fn call_depth(function: &Function, inputs: &[Option<Lazy>]) -> u32 {
    deepest(
        inputs
            .iter()
            .flatten()
            .chain(function.outer())
            .chain(function.this()),
    )
}

impl Kept {
    /// Finish keeping the recipe after evaluation. Release any large
    /// temporary inputs we alone retain and count the remaining depth.
    fn finish(&mut self) -> u32 {
        1 + match self {
            Kept::Entry => 0,
            Kept::Slot { env, .. } => env.finish_recipe(),
            Kept::Coerce { source, .. } => deepest(source.iter()),
            Kept::Rest(step) => step
                .as_ref()
                .expect("a kept rest has a step")
                .inputs_depth(),
            Kept::UnaryCall { function, input } => {
                call_depth(function, std::slice::from_ref(input))
            }
            Kept::Other(state) => state.inputs_depth(),
        }
    }
}

impl State {
    /// The deepest of the depths of the inputs its recipe holds, if it
    /// is pending: what holding it holds.
    fn inputs_depth(&self) -> u32 {
        match self {
            State::Pending { env, .. } => deepest(env.iter()),
            State::Coerce { source, .. } | State::Fold { source, .. } => deepest(source.iter()),
            State::Call {
                function, inputs, ..
            } => call_depth(function, inputs.as_slice()),
            State::HostCall { callable, args, .. } => {
                deepest(callable.iter().chain(args.iter().map(|(arg, _)| arg)))
            }
            State::Bind { source, object, .. } => {
                deepest(source.iter().chain(std::iter::once(object)))
            }
            State::Operation { args, .. } => deepest(args.iter().map(|arg| &arg.0)),
            State::Rest { step, .. } => {
                step.as_ref().expect("a new rest has a step").inputs_depth()
            }
            State::Entry
            | State::Running { .. }
            | State::Suspended { .. }
            | State::Done
            | State::Failed(..)
            | State::Refused(_) => 0,
        }
    }
}

impl Made {
    /// Keep the pending step's allocation as its recipe. Until the
    /// identity is known the evaluator needs a copy of the step, but
    /// that copy fits on its task stack.
    pub(crate) fn begin_rest(&mut self, step: Box<crate::rest::Step>) -> crate::rest::Step {
        if !matches!(self, Self::Unknown) {
            return *step;
        }
        let work = (*step).clone();
        *self = Self::Kept(Kept::Rest(Some(step)));
        work
    }

    /// The lazy values it holds, taken out, for [`dismantle`].
    fn take_inputs(&mut self, taken: &mut Vec<Lazy>) {
        match self {
            Made::Kept(Kept::Slot { env, .. }) => env.take_inputs(taken),
            Made::Kept(Kept::Coerce { source, .. }) => taken.extend(source.take()),
            Made::Kept(Kept::UnaryCall { input, .. }) => taken.extend(input.take()),
            Made::Kept(Kept::Rest(step)) => {
                if let Some(step) = step.take() {
                    step.into_inputs(taken);
                }
            }
            Made::Kept(Kept::Other(state)) => state.take_inputs(taken),
            Made::Unknown | Made::Unique(_) | Made::Kept(Kept::Entry) | Made::Hash(_) => {}
        }
    }
}

impl Drop for Made {
    fn drop(&mut self) {
        if let Made::Kept(_) = self {
            let mut taken = Vec::new();
            self.take_inputs(&mut taken);
            dismantle(taken);
        }
    }
}

/// A cell's lock, held: it gives the state, and [`StateGuard::made`].
pub(crate) struct StateGuard<'a>(MutexGuard<'a, Locked>);

impl StateGuard<'_> {
    /// What is known of how the value was made.
    pub(crate) fn made(&mut self) -> &mut Made {
        &mut self.0.made
    }
}

impl std::ops::Deref for StateGuard<'_> {
    type Target = State;

    fn deref(&self) -> &State {
        &self.0.state
    }
}

impl std::ops::DerefMut for StateGuard<'_> {
    fn deref_mut(&mut self) -> &mut State {
        &mut self.0.state
    }
}

/// What a [`Lazy`] shares.
struct Cell {
    /// How it is computed, until it has been, and how it was made.
    state: Mutex<Locked>,
    /// Its value, once computed, which is read without taking the lock: a
    /// load, with no write, so that threads reading values they share do
    /// not contend for them. It is set before the state becomes
    /// [`State::Done`]. A slot retained only as an input to a kept
    /// recipe may later discard the buffer. See [`Lazy::release_payload`].
    done: OnceLock<Value>,
    /// The contents at depths a host has actually needed to fingerprint.
    contents: OnceLock<Box<Contents>>,
    /// Where it was made, which its code runs in.
    context: Context,
    /// Whether computing it in full can fail, as far as the checker knows:
    /// whether a `try` that made it must compute it before choosing a side.
    fails: bool,
    /// Set only after all the parts of this container have succeeded.
    /// A shared value may have exponentially many paths to its parts.
    complete: AtomicBool,
    /// How many recipes deep its kept recipe is: one more than the deepest
    /// of its inputs', or none if it keeps none. See
    /// [`crate::value_identity`].
    depth: std::sync::atomic::AtomicU32,
    /// See [`Lazy::born`].
    #[cfg(debug_assertions)]
    born: u64,
}

/// A call's slots, before their defaults have been filled in. Keep
/// unary inputs inline: a list can hold one such call per item.
#[derive(Clone)]
pub(crate) enum CallInputs {
    One(Option<Lazy>),
    Many(Vec<Option<Lazy>>),
}

impl From<Lazy> for CallInputs {
    fn from(input: Lazy) -> Self {
        Self::One(Some(input))
    }
}

impl From<Vec<Option<Lazy>>> for CallInputs {
    fn from(inputs: Vec<Option<Lazy>>) -> Self {
        Self::Many(inputs)
    }
}

impl CallInputs {
    pub(crate) fn as_slice(&self) -> &[Option<Lazy>] {
        match self {
            Self::One(input) => std::slice::from_ref(input),
            Self::Many(inputs) => inputs,
        }
    }

    pub(crate) fn as_mut_slice(&mut self) -> &mut [Option<Lazy>] {
        match self {
            Self::One(input) => std::slice::from_mut(input),
            Self::Many(inputs) => inputs.as_mut_slice(),
        }
    }

    /// Move the inputs out in slot order, preserving omitted arguments.
    pub(crate) fn take(&mut self) -> impl ExactSizeIterator<Item = Option<Lazy>> {
        self.as_mut_slice().iter_mut().map(Option::take)
    }

    pub(crate) fn push_state(&mut self, state: Lazy) {
        match self {
            Self::Many(inputs) => inputs.push(Some(state)),
            Self::One(first) => *self = Self::Many(vec![first.take(), Some(state)]),
        }
    }
}

pub(crate) enum State {
    /// The result of the loaded file.
    Entry,
    /// The final carried value of a range reduction. Its source is the
    /// initial value, which can itself be pending.
    Fold {
        plan: Arc<crate::eval::Fold>,
        source: Option<Lazy>,
    },
    /// Not computed: slot `slot` of a run of body `body` of `fragment`,
    /// whose initializer computes it reading `env`, the lazy values of the
    /// slots the initializer can read, in the order the body's captures
    /// list them.
    Pending {
        fragment: FragmentId,
        body: BodyId,
        slot: Slot,
        env: Captured,
    },
    /// Not computed: `source` converted, once it is computed, with
    /// `coercion`. A failure to convert is reported at `span`. `source` is
    /// only taken out to be dropped or computed.
    Coerce {
        source: Option<Lazy>,
        coercion: Arc<Coercion>,
        span: Span,
    },
    /// Not computed: a call of `function` with `inputs`, made at `span`.
    Call {
        function: Function,
        inputs: CallInputs,
        span: Span,
    },
    /// A call a host requests, with arguments still lazy.
    HostCall {
        callable: Option<Lazy>,
        args: Box<[(Lazy, crate::types::RtType)]>,
        instance: Option<Arc<crate::types::RtCallable>>,
        span: Span,
    },
    /// Not computed: `source`, and if that is a function in an object that
    /// is not bound, bound to `object`. Reported at `span`.
    Bind {
        source: Option<Lazy>,
        object: Lazy,
        span: Span,
    },
    /// The rest of a list. Take the step once, either to start the work
    /// or to dismantle it. Keep the span out of the identity recipe.
    Rest {
        step: Option<Box<crate::rest::Step>>,
        span: Span,
    },
    /// Not issued: the answer of a call of operation `op` with `args`,
    /// written at `place`. See [`crate::operation`].
    Operation {
        op: OpId,
        args: Box<[LazyValue]>,
        place: Span,
    },
    /// Being computed, by the code at `span`, on the stacks of the run of
    /// the evaluator `by`, which a thread is running now. A run that needs
    /// it while it is running here waits, unless that would never end: see
    /// [`crate::graph`]. `waited` says whether one waits, so that it is
    /// woken when the value is computed.
    ///
    /// `read`, if its work was set aside and taken up again, is where the
    /// code that took it up needed it, if a trace would say: what needed it
    /// when its computation began is what the evaluator's `Fill` of it
    /// records. `doom` is its own failure, once it is found to be a value
    /// of a cycle: see [`Lazy::doom`].
    Running {
        span: Span,
        by: RunId,
        waited: bool,
        read: Option<Option<Span>>,
        doom: Option<Arc<EvalError>>,
    },
    /// Being computed, by the code at the span, whose work was set aside:
    /// the strand computing it was cut here, and its work is kept, to be
    /// taken up by the next strand that needs the value. The work's top
    /// task says what it waits for, if anything: see
    /// [`crate::eval::Strand`]. `need` is the code that needed it when its
    /// computation began, if a trace says: whichever strand takes the work
    /// up, a failure in it has the trace it would have had, had it not
    /// been set aside. `waited` says whether a run waits for a strand to
    /// take the work up, so that it is woken when one does; `doom` is its
    /// failure, if it is a value of a cycle, as for [`State::Running`].
    Suspended {
        span: Span,
        work: Box<crate::eval::Strand>,
        need: Option<Span>,
        waited: bool,
        doom: Option<Arc<EvalError>>,
    },
    /// Computed. Only a private input to a kept slot recipe can have
    /// discarded its value.
    Done,
    /// Computing it failed, with this error and the try that could catch
    /// it. A value that needed a failing input may have been made inside a
    /// different try. Reading it again must not move the failure there.
    Failed(Arc<EvalError>, Context),
    /// The answer of a call that the host answered with this error, which
    /// each call that needs it throws where it is written, in its own
    /// context: see [`crate::operation`].
    Refused(Arc<EvalError>),
}

impl State {
    /// The lazy values its recipe holds, taken out, for [`dismantle`].
    fn take_inputs(&mut self, taken: &mut Vec<Lazy>) {
        match self {
            State::Pending { env, .. } => env.take_inputs(taken),
            State::Coerce { source, .. } | State::Fold { source, .. } => {
                taken.extend(source.take())
            }
            State::Call { inputs, .. } => {
                taken.extend(inputs.take().flatten());
            }
            State::HostCall { callable, args, .. } => {
                taken.extend(callable.take());
                taken.extend(std::mem::take(args).into_iter().map(|(arg, _)| arg));
            }
            State::Bind { source, .. } => taken.extend(source.take()),
            State::Operation { args, .. } => {
                taken.extend(std::mem::take(args).into_iter().map(|arg| arg.0));
            }
            State::Suspended { work, .. } => taken.extend(work.take_next()),
            State::Rest { step, .. } => {
                if let Some(step) = step.take() {
                    step.into_inputs(taken);
                }
            }
            State::Entry
            | State::Running { .. }
            | State::Done
            | State::Failed(..)
            | State::Refused(_) => {}
        }
    }
}

impl Drop for State {
    fn drop(&mut self) {
        if !matches!(self, State::Running { .. } | State::Done) {
            let mut taken = Vec::new();
            self.take_inputs(&mut taken);
            dismantle(taken);
        }
    }
}

impl State {
    /// Being computed, by the code at `span`, on the stacks of `by`.
    pub(crate) fn running(span: Span, by: RunId) -> Self {
        State::Running {
            span,
            by,
            waited: false,
            read: None,
            doom: None,
        }
    }
}

/// Identifies a run of the evaluator: a machine running a strand of a
/// graph, from when it starts until it stops, on one thread.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) struct RunId(u64);

impl RunId {
    /// A run no other has been or will be.
    pub(crate) fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

impl Lazy {
    pub(crate) fn host_call(
        callable: Lazy,
        args: Box<[(Lazy, crate::types::RtType)]>,
        instance: Option<Arc<crate::types::RtCallable>>,
        span: Span,
    ) -> Self {
        Self::new(
            State::HostCall {
                callable: Some(callable),
                args,
                instance,
                span,
            },
            None,
            true,
        )
    }
    /// A reference that does not keep this value alive.
    pub(crate) fn downgrade(&self) -> WeakLazy {
        WeakLazy(Arc::downgrade(&self.0))
    }
    fn new(state: State, context: Context, fails: bool) -> Self {
        // A value waiting to be computed holds its recipe's inputs, and so
        // what they hold.
        let depth = 1 + state.inputs_depth();
        let made = Self::made(state, OnceLock::new(), context, fails);
        made.set_depth(depth);
        made
    }

    fn made(state: State, done: OnceLock<Value>, context: Context, fails: bool) -> Self {
        #[cfg(any(test, feature = "count-cells"))]
        count::made();
        Self(Arc::new(Cell {
            state: Mutex::new(Locked {
                state,
                made: Made::Unknown,
            }),
            done,
            contents: OnceLock::new(),
            context,
            fails,
            complete: AtomicBool::new(false),
            depth: std::sync::atomic::AtomicU32::new(0),
            #[cfg(debug_assertions)]
            born: {
                static NEXT: AtomicU64 = AtomicU64::new(0);
                NEXT.fetch_add(1, Ordering::Relaxed)
            },
        }))
    }

    /// When it was made, among the values of every graph: a value made
    /// later has a larger number. Kept in debug builds only, to check that
    /// locks are taken from newer values to older ones.
    #[cfg(debug_assertions)]
    pub(crate) fn born(&self) -> u64 {
        self.0.born
    }

    /// How many recipes deep its kept recipe is.
    pub(crate) fn depth(&self) -> u32 {
        self.0.depth.load(Ordering::Relaxed)
    }

    /// Records how many recipes deep its kept recipe is.
    pub(crate) fn set_depth(&self, depth: u32) {
        self.0.depth.store(depth, Ordering::Relaxed);
    }

    /// A value that slot `slot` of a run of `body` of `fragment` computes,
    /// reading `env`, made in `context`. `fails` says whether computing it
    /// can fail.
    pub(crate) fn pending(
        fragment: FragmentId,
        body: BodyId,
        slot: Slot,
        env: Captured,
        context: Context,
        fails: bool,
    ) -> Self {
        let state = State::Pending {
            fragment,
            body,
            slot,
            env,
        };
        // A root run has no inputs or outer captures. Its pending slots
        // hold only earlier pending slots in the same static body, never
        // history from a loop or a call. Count their recipes when they
        // finish, like any other slot. Counting the unforced chain here
        // can trigger hashing just to look at one field of a deep object.
        if body == BodyId::ROOT {
            Self::made(state, OnceLock::new(), context, fails)
        } else {
            Self::new(state, context, fails)
        }
    }

    pub(crate) fn fold(
        plan: crate::eval::Fold,
        source: Self,
        context: Context,
        fails: bool,
    ) -> Self {
        Self::new(
            State::Fold {
                plan: Arc::new(plan),
                source: Some(source),
            },
            context,
            fails,
        )
    }

    /// A value that stands in for an argument left out, until the default
    /// that replaces it is made. It is never read.
    pub(crate) fn placeholder() -> Self {
        Self::done(Value::None)
    }

    /// The loaded file's result, before it is needed.
    pub(crate) fn entry() -> Self {
        Self::new(State::Entry, None, true)
    }

    /// A value already computed.
    pub(crate) fn done(value: Value) -> Self {
        let held = held_depth(&value);
        let made = Self::made(State::Done, OnceLock::from(value), None, false);
        if held > 0 {
            made.set_depth(held);
        }
        made
    }

    /// A call of `function` with `inputs`, made at `span` in `context`, run
    /// when its result is first needed. `fails` says whether it can fail.
    pub(crate) fn call(
        function: Function,
        inputs: impl Into<CallInputs>,
        span: Span,
        context: Context,
        fails: bool,
    ) -> Self {
        Self::new(
            State::Call {
                function,
                inputs: inputs.into(),
                span,
            },
            context,
            fails,
        )
    }

    /// The rest of a list, which `step` finds when it is first needed,
    /// reported at `span`. Made in `context`, the context of the code that
    /// made the list; `fails` says whether finding it can fail.
    pub(crate) fn rest(step: crate::rest::Step, span: Span, context: Context, fails: bool) -> Self {
        Self::new(
            State::Rest {
                step: Some(Box::new(step)),
                span,
            },
            context,
            fails,
        )
    }

    /// `source`, bound to `object` if it is a function in an object that is
    /// not bound, when it is first needed. Made in `context`.
    pub(crate) fn bind(source: Lazy, object: Lazy, span: Span, context: Context) -> Self {
        let fails = source.may_fail();
        Self::new(
            State::Bind {
                source: Some(source),
                object,
                span,
            },
            context,
            fails,
        )
    }

    /// `source`, converted with `coercion` when it is first needed. Made in
    /// `context`; `converting_fails` says whether converting can fail.
    pub(crate) fn coerce(
        source: Lazy,
        coercion: Arc<Coercion>,
        span: Span,
        context: Context,
        converting_fails: bool,
    ) -> Self {
        let fails = converting_fails || source.may_fail();
        Self::new(
            State::Coerce {
                source: Some(source),
                coercion,
                span,
            },
            context,
            fails,
        )
    }

    /// The answer of a call of operation `op` with `args`, written at
    /// `place`, issued when it is first needed. `fails` says whether the
    /// operation can throw. Its context is the top level: the code that
    /// computes it only tests the host's answer, and an error answered
    /// fails each call that needs it in that call's own context.
    pub(crate) fn operation(op: OpId, args: Box<[LazyValue]>, place: Span, fails: bool) -> Self {
        Self::new(State::Operation { op, args, place }, None, fails)
    }

    /// Where it was made, which its code runs in.
    pub(crate) fn context(&self) -> &Context {
        &self.0.context
    }

    /// Where it is: which no other lazy value can be while it lives.
    pub(crate) fn address(&self) -> usize {
        Arc::as_ptr(&self.0).addr()
    }

    /// Whether computing it can fail, as far as the checker knows: a value
    /// that has failed can, and one computed can only in its parts.
    pub(crate) fn may_fail(&self) -> bool {
        if self.computed().is_some() {
            return false;
        }
        match &*self.lock() {
            State::Done => false,
            State::Failed(..) | State::Refused(_) => true,
            _ => self.0.fails,
        }
    }

    /// The state, locked.
    pub(crate) fn lock(&self) -> StateGuard<'_> {
        // A lock is only held to read or replace the state, which cannot
        // panic, so it is never poisoned.
        StateGuard(
            self.0
                .state
                .lock()
                .expect("a lazy value's lock is never poisoned"),
        )
    }

    /// Whether two lazy values are the same one.
    pub(crate) fn same(&self, other: &Lazy) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// The value, if it has been computed, read without taking the lock.
    pub(crate) fn computed(&self) -> Option<&Value> {
        self.0.done.get()
    }

    /// Whether a previous traversal finished this container. A miss is
    /// harmless. A hit must also publish the completed parts to this run.
    pub(crate) fn complete(&self) -> bool {
        self.0.complete.load(Ordering::Acquire)
    }

    pub(crate) fn mark_complete(&self) {
        self.0.complete.store(true, Ordering::Release);
    }

    pub(crate) fn fingerprint(&self, need: Need) -> Option<Hash> {
        if need == Need::Lazy {
            return self.origin();
        }
        self.0
            .contents
            .get()?
            .lock()
            .expect("value fingerprints did not panic")
            .iter()
            .find_map(|(depth, hash)| (*depth == need).then_some(*hash))
    }

    pub(crate) fn keep_fingerprint(&self, need: Need, hash: Hash) -> Hash {
        if need == Need::Lazy {
            return self.keep_origin(hash);
        }
        let mut contents = self
            .0
            .contents
            .get_or_init(Box::default)
            .lock()
            .expect("value fingerprints did not panic");
        if let Some((_, kept)) = contents.iter().find(|(depth, _)| *depth == need) {
            return *kept;
        }
        contents.push((need, hash));
        hash
    }

    /// The fingerprint of how it was made, once it has been found. Not to
    /// be asked while its lock is held: see [`StateGuard::made`].
    pub(crate) fn origin(&self) -> Option<Hash> {
        match self.lock().made() {
            Made::Hash(hash) => Some(*hash),
            Made::Unknown | Made::Unique(_) | Made::Kept(_) => None,
        }
    }

    /// Keeps `hash` as the fingerprint of how it was made, unless one was
    /// kept first, and gives the one kept.
    pub(crate) fn keep_origin(&self, hash: Hash) -> Hash {
        let mut state = self.lock();
        match state.made() {
            Made::Hash(kept) => *kept,
            made => {
                // A kept recipe, and the values it holds, go.
                *made = Made::Hash(hash);
                self.set_depth(0);
                hash
            }
        }
    }

    /// The value, if it has been computed.
    pub(crate) fn value(&self) -> Option<Value> {
        self.computed().cloned()
    }

    /// A kept slot takes its inputs only by how they were made. Exclusive
    /// access to both the environment and this cell rules out any reader
    /// of the value, even one holding a weak reference. A value made
    /// computed without a saved origin still needs its contents.
    fn release_payload(&mut self) {
        if self.computed().is_some_and(large_payload)
            && let Some(cell) = Arc::get_mut(&mut self.0)
        {
            let locked = cell
                .state
                .get_mut()
                .expect("a lazy value's lock is never poisoned");
            if !matches!(locked.made, Made::Unknown) {
                debug_assert!(matches!(locked.state, State::Done));
                cell.done.take();
            }
        }
    }

    /// The run computing it, if it is being computed.
    pub(crate) fn running_by(&self) -> Option<RunId> {
        match &*self.lock() {
            State::Running { by, .. } => Some(*by),
            _ => None,
        }
    }

    /// Records that a run waits for it, if `by` is still computing it, so
    /// that the run is woken when it is computed. Returns whether `by` was.
    pub(crate) fn wait_on(&self, by: RunId) -> bool {
        match &mut *self.lock() {
            State::Running {
                by: running,
                waited,
                ..
            } if *running == by => {
                *waited = true;
                true
            }
            _ => false,
        }
    }

    /// Sets aside `work`, the work of computing it, cut from the strand
    /// that was computing it, for the next strand that needs it to take up.
    /// The code at `need` needed it when its computation began. Returns
    /// whether a run waits for it.
    pub(crate) fn suspend(&self, work: crate::eval::Strand, need: Option<Span>) -> bool {
        let mut state = self.lock();
        let State::Running {
            span, waited, doom, ..
        } = &mut *state
        else {
            unreachable!("only a value being computed has work to set aside");
        };
        let (span, waited, doom) = (*span, *waited, doom.take());
        *state = State::Suspended {
            span,
            work: Box::new(work),
            need,
            waited: false,
            doom,
        };
        waited
    }

    /// Whether its work is set aside, for a strand to take up; if it is,
    /// records that a run waits for that, so that the strand that takes it
    /// up wakes the run.
    pub(crate) fn wait_taken(&self) -> bool {
        match &mut *self.lock() {
            State::Suspended { waited, .. } => {
                *waited = true;
                true
            }
            _ => false,
        }
    }

    /// Where it is computed, and, if its work was taken up, where the code
    /// that took it up needed it: if it is being computed.
    pub(crate) fn running_at(&self) -> Option<(Span, Option<Option<Span>>)> {
        match &*self.lock() {
            State::Running { span, read, .. } => Some((*span, *read)),
            _ => None,
        }
    }

    /// Records that it is a value of a cycle, being computed, whose own
    /// failure is `error`: when its computation is abandoned, it fails with
    /// that, whatever failure abandons it, and that failure goes on from it.
    /// So each value of a cycle fails as itself, whichever value of the
    /// cycle was needed first. A value found in a cycle again keeps the
    /// failure it was given first.
    pub(crate) fn doom(&self, error: Arc<EvalError>) {
        if let State::Running { doom, .. } = &mut *self.lock()
            && doom.is_none()
        {
            *doom = Some(error);
        }
    }

    /// Records the computed value. Returns whether a run waits for it,
    /// and whether its kept recipe is now more than
    /// [`crate::value_identity::DEPTH`] recipes deep, so that its
    /// fingerprint is to be found now and the recipes below it let go.
    pub(crate) fn fill(&self, value: Value) -> (bool, bool) {
        let held = held_depth(&value);
        let set = self.0.done.set(value);
        debug_assert!(set.is_ok(), "a value is computed once");
        let mut old = self.lock();
        let State::Running { waited, .. } = *old else {
            unreachable!("only a value being computed is finished");
        };
        *old = State::Done;
        // Its inputs that it needed are computed now, so their depths are
        // known: when it was forced, they might not have been.
        let (kept, deep) = match old.made() {
            Made::Kept(kept) => {
                let depth = kept.finish();
                (depth, depth > crate::value_identity::DEPTH)
            }
            _ => (0, false),
        };
        self.set_depth(kept.max(held));
        (waited, deep)
    }

    /// Records that computing it failed with `error`, after `needed` adds
    /// to `error` what needed it. But a value of a cycle fails with its own
    /// failure, which replaces `error`, and `needed` is not called: see
    /// [`Lazy::doom`]. Returns whether a run waits for it.
    pub(crate) fn fail(
        &self,
        error: &mut EvalError,
        target: &Context,
        needed: impl FnOnce(&mut EvalError),
    ) -> bool {
        let mut state = self.lock();
        let State::Running { waited, doom, .. } = &mut *state else {
            unreachable!("only a value being computed fails");
        };
        let waited = *waited;
        let failure = match doom.take() {
            Some(own) => {
                *error = (*own).clone();
                own
            }
            None => {
                needed(error);
                Arc::new(error.clone())
            }
        };
        *state = State::Failed(failure, target.clone());
        waited
    }

    /// Records that the call whose answer it is was answered with `error`,
    /// which each call that needs it throws. Returns whether a run waits
    /// for it.
    pub(crate) fn refuse(&self, error: Arc<EvalError>) -> bool {
        self.finish(State::Refused(error))
    }

    /// Replaces the state of a value being computed with `state`, and
    /// returns whether a run waits for it.
    fn finish(&self, state: State) -> bool {
        let mut old = self.lock();
        let State::Running { waited, .. } = *old else {
            unreachable!("only a value being computed is finished");
        };
        *old = state;
        waited
    }
}

/// How many recipes deep the kept recipes of `value`'s parts are: what a
/// value keeps, a value that keeps it keeps too.
fn held_depth(value: &Value) -> u32 {
    match value.plain_ref() {
        Value::Object(object) => object.held_depth(),
        Value::List(list) => list.held_depth(),
        _ => 0,
    }
}

/// Limit the extra ownership checks to sizeable buffers. Only a bare
/// buffer can be released here. Even a mark may own other values whose
/// destructors must not run while the consumer's lock is held.
fn large_payload(value: &Value) -> bool {
    const LARGE: usize = 256 * 1024;
    match value {
        Value::String(text) => text.len() >= LARGE,
        Value::Bytes(bytes) => bytes.len() >= LARGE,
        _ => false,
    }
}

/// A reference to a graph-owned value that a pending answer can hold
/// without forming a reference cycle.
#[derive(Clone, Debug)]
pub(crate) struct WeakLazy(Weak<Cell>);

impl WeakLazy {
    pub(crate) fn upgrade(&self) -> Option<Lazy> {
        self.0.upgrade().map(Lazy)
    }

    /// A hint for caches only. The count may change at any time.
    pub(crate) fn shared(&self) -> bool {
        self.0.strong_count() > 1
    }
}

#[cfg(any(test, feature = "count-cells"))]
impl Drop for Cell {
    fn drop(&mut self) {
        count::freed();
    }
}

impl fmt::Debug for Lazy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(value) = self.computed() {
            return write!(f, "Lazy({value:?})");
        }
        match self
            .0
            .state
            .try_lock()
            .as_deref()
            .map(|locked| &locked.state)
        {
            Ok(State::Entry) => f.write_str("Lazy(entry)"),
            Ok(State::Done) => f.write_str("Lazy(done)"),
            Ok(State::Pending { slot, .. }) => write!(f, "Lazy(pending {slot:?})"),
            Ok(State::Fold { .. }) => f.write_str("Lazy(folding)"),
            Ok(State::Coerce { .. }) => f.write_str("Lazy(converting)"),
            Ok(State::Call { .. }) => f.write_str("Lazy(call)"),
            Ok(State::HostCall { .. }) => f.write_str("Lazy(host call)"),
            Ok(State::Bind { .. }) => f.write_str("Lazy(binding)"),
            Ok(State::Operation { .. }) => f.write_str("Lazy(not issued)"),
            Ok(State::Rest { .. }) => f.write_str("Lazy(rest)"),
            Ok(State::Running { .. }) => f.write_str("Lazy(running)"),
            Ok(State::Suspended { .. }) => f.write_str("Lazy(suspended)"),
            Ok(State::Failed(..)) => f.write_str("Lazy(failed)"),
            Ok(State::Refused(_)) => f.write_str("Lazy(refused)"),
            Err(_) => f.write_str("Lazy(locked)"),
        }
    }
}

/// Drops `values` without recursing, so that dropping objects and lists
/// nested however deeply, or a chain of pending values however long,
/// cannot overflow the stack. Each lazy value that only these hold has what
/// it holds taken out before it is dropped, so that its own `drop` has
/// nothing to do: a computed object's fields, a computed list's items, a
/// pending value's environment, or the value the work of a suspended value
/// needs next, which a chain of suspended values holds each by the one
/// before.
pub(crate) fn dismantle(mut values: Vec<Lazy>) {
    while let Some(value) = values.pop() {
        let Some(mut cell) = Arc::into_inner(value.0) else {
            continue;
        };
        if let Some(value) = cell.done.take() {
            value.into_parts(&mut values);
        }
        let locked = cell
            .state
            .get_mut()
            .expect("a lazy value's lock is never poisoned");
        locked.made.take_inputs(&mut values);
        locked.state.take_inputs(&mut values);
    }
}

/// The slots code can read while it runs: the lazy values of the slots
/// its captures list, in the same order. The code is `code` of body `body`
/// of `fragment`.
///
/// It names its code rather than borrowing it, so that it can be kept
/// past one run of the evaluator, as the work of a value that waits is:
/// what it reads is found in the program the code is run with.
pub(crate) struct Env {
    pub(crate) fragment: FragmentId,
    pub(crate) body: BodyId,
    pub(crate) code: Code,
    pub(crate) values: Captured,
}

/// The lazy values of the slots some code reads, shared, so that the
/// code computing a value and the record of how the value was made can
/// both hold them without copying them.
#[derive(Clone)]
pub(crate) enum Captured {
    /// An empty environment or a single slot, as in a parameter load.
    Inline(Option<Lazy>),
    /// Several captures share the same array between work and recipe.
    Shared(Arc<[Lazy]>),
}

impl Default for Captured {
    fn default() -> Self {
        Self::Inline(None)
    }
}

impl Captured {
    /// A small result such as a length should not retain a large
    /// temporary string just to be able to identify the result later.
    /// Check for these as we count the depths of the inputs. The slots
    /// are now held by a kept recipe, which needs only their origins.
    fn finish_recipe(&mut self) -> u32 {
        let values = match self {
            Self::Inline(input) => {
                return input.as_mut().map_or(0, |input| {
                    let depth = input.depth();
                    input.release_payload();
                    depth
                });
            }
            Self::Shared(values) => values,
        };
        let mut depth = 0;
        let mut large = false;
        for input in values.iter() {
            depth = depth.max(input.depth());
            large |= input.computed().is_some_and(large_payload);
        }
        if large && let Some(inputs) = Arc::get_mut(values) {
            for input in inputs {
                input.release_payload();
            }
        }
        depth
    }

    /// Takes them out, to be dropped one at a time, as [`dismantle`]
    /// drops a chain: those that nothing else holds, and none if others
    /// hold them too, which let them go when they are done.
    pub(crate) fn take_inputs(&mut self, taken: &mut Vec<Lazy>) {
        match std::mem::take(self) {
            Self::Inline(input) => taken.extend(input),
            Self::Shared(values) if Arc::strong_count(&values) == 1 => {
                taken.extend_from_slice(&values)
            }
            Self::Shared(_) => {}
        }
    }
}

impl From<Arc<[Lazy]>> for Captured {
    fn from(values: Arc<[Lazy]>) -> Self {
        Self::Shared(values)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(target_pointer_width = "64")]
    fn a_kept_call_does_not_enlarge_a_lazy_cell() {
        assert!(std::mem::size_of::<CallInputs>() <= std::mem::size_of::<Vec<Option<Lazy>>>());
        assert!(std::mem::size_of::<Kept>() <= 32);
        assert!(std::mem::size_of::<Made>() <= 40);
    }

    #[test]
    fn call_inputs_keep_the_receiver_defaults_and_returned_state_in_order() {
        let receiver = Lazy::done(Value::from(7));
        let arg = Lazy::done(Value::from(10));
        let state = Lazy::done(Value::None);
        let mut inputs = CallInputs::Many(vec![Some(receiver.clone()), None, Some(arg.clone())]);
        inputs.push_state(state.clone());
        let mut read = inputs.take();
        assert!(read.next().flatten().unwrap().same(&receiver));
        assert!(matches!(read.next(), Some(None)));
        assert!(read.next().flatten().unwrap().same(&arg));
        assert!(read.next().flatten().unwrap().same(&state));
        assert!(read.next().is_none());

        let mut one = CallInputs::from(arg.clone());
        assert!(one.take().next().flatten().unwrap().same(&arg));
        assert!(one.as_slice()[0].is_none());
    }

    #[test]
    #[cfg(target_pointer_width = "64")]
    fn one_inline_capture_takes_no_extra_space() {
        assert!(std::mem::size_of::<Captured>() <= 16);
        assert!(std::mem::size_of::<State>() <= 48);
    }

    #[test]
    fn a_single_capture_shares_the_slot_until_only_its_recipe_needs_it() {
        let source = Lazy::done(Value::String("x".repeat(512 * 1024).into()));
        let origin = [7; 32];
        source.keep_origin(origin);
        let captures = [SlotRef::local(Slot::new(0))];
        let mut inputs = capture(&captures, &[source], &[], &[]);
        assert!(matches!(inputs, Captured::Inline(Some(_))));
        let work = inputs.clone();
        assert!(inputs[0].same(&work[0]));
        inputs.finish_recipe();
        assert!(work[0].computed().is_some());
        let weak = work[0].downgrade();
        drop(work);
        inputs.finish_recipe();
        assert!(weak.upgrade().unwrap().computed().is_some());
        drop(weak);
        inputs.finish_recipe();
        assert!(inputs[0].computed().is_none());
        assert_eq!(inputs[0].origin(), Some(origin));
    }

    #[test]
    fn pending_and_remembered_list_steps_release_each_input_once() {
        use gcsl2_diagnostics::{SourceMap, TextRange};

        let span = Span::new(SourceMap::new().add("test", ""), TextRange::default());
        let source = Lazy::done(Value::None);
        let weak = source.downgrade();
        let step = crate::rest::Step::Convert {
            source,
            coercion: Arc::new(Coercion::Float),
        };
        let mut kept = Made::Unknown;
        let step = kept.begin_rest(Box::new(step));
        let mut pending = State::Rest {
            step: Some(Box::new(step)),
            span,
        };
        let mut inputs = Vec::new();
        for _ in 0..2 {
            kept.take_inputs(&mut inputs);
            pending.take_inputs(&mut inputs);
        }
        assert_eq!(inputs.len(), 2);
        assert!(inputs[0].same(&inputs[1]));
        dismantle(inputs);
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn only_a_private_buffer_with_an_independent_origin_can_be_freed() {
        let bytes = Lazy::done(Value::Bytes(vec![42; 512 * 1024].into()));
        let text = Lazy::done(Value::String("x".repeat(512 * 1024).into()));
        let mut inputs: Captured = [bytes, text].into_iter().collect();
        inputs.finish_recipe();
        assert!(inputs.iter().all(|input| input.computed().is_some()));

        let hash = [7; 32];
        for input in inputs.iter() {
            input.keep_origin(hash);
        }
        let shared = inputs.clone();
        inputs.finish_recipe();
        assert!(shared.iter().all(|input| input.computed().is_some()));
        drop(shared);

        let weak = inputs[0].downgrade();
        let strong = inputs[1].clone();
        inputs.finish_recipe();
        assert!(weak.upgrade().unwrap().computed().is_some());
        assert!(strong.computed().is_some());
        drop((weak, strong));
        inputs.finish_recipe();
        for input in inputs.iter() {
            assert!(input.computed().is_none());
            assert_eq!(input.origin(), Some(hash));
        }
    }
}

impl FromIterator<Lazy> for Captured {
    fn from_iter<I: IntoIterator<Item = Lazy>>(values: I) -> Self {
        Self::Shared(values.into_iter().collect())
    }
}

impl std::ops::Deref for Captured {
    type Target = [Lazy];

    fn deref(&self) -> &[Lazy] {
        match self {
            Self::Inline(input) => input.as_slice(),
            Self::Shared(values) => values,
        }
    }
}

/// Which code of a body an [`Env`] is for.
#[derive(Clone, Copy)]
pub(crate) enum Code {
    /// Its entry node: the program's root, a loop's control, or a
    /// function's result.
    Entry,
    /// The initializer of a slot.
    Initializer(Slot),
}

impl Env {
    /// The slots its code can read, as `program` lists them.
    pub(crate) fn captures<'p>(&self, program: &'p Program) -> &'p [SlotRef] {
        let body = program.fragment(self.fragment).body(self.body);
        match self.code {
            Code::Entry => body.entry_captures(),
            Code::Initializer(slot) => body.captures(slot),
        }
    }

    /// The lazy value in `slot`, which must be one the code can read, as
    /// `program` lists them.
    pub(crate) fn slot(&self, program: &Program, slot: SlotRef) -> &Lazy {
        lookup(self.captures(program), &self.values, slot)
    }
}

/// The lazy value in `slot`, among `values`, the lazy values of the slots
/// `captures` lists. `slot` must be one of them.
pub(crate) fn lookup<'a>(captures: &[SlotRef], values: &'a [Lazy], slot: SlotRef) -> &'a Lazy {
    let index = captures
        .binary_search(&slot)
        .expect("code reads only the slots its captures list");
    &values[index]
}

/// The lazy values of `captures`, slots as code in a run of a body refers
/// to them. Slots of the run itself come from `own`, which holds its slots
/// made so far. Slots of the runs around it come from `outer`, the lazy
/// values of the slots `outer_captures` lists, as code in the body around
/// it refers to them.
pub(crate) fn capture(
    captures: &[SlotRef],
    own: &[Lazy],
    outer_captures: &[SlotRef],
    outer: &[Lazy],
) -> Captured {
    let value = |slot: &SlotRef| match slot.up.checked_sub(1) {
        None => own[slot.slot.index()].clone(),
        Some(up) => lookup(
            outer_captures,
            outer,
            SlotRef {
                up,
                slot: slot.slot,
            },
        )
        .clone(),
    };
    match captures {
        [] => Captured::default(),
        [slot] => Captured::Inline(Some(value(slot))),
        slots => slots.iter().map(value).collect(),
    }
}

/// Counts of lazy values on this thread, for measuring how much an
/// evaluation keeps.
///
/// Each thread counts the values it makes and the values it frees, so that
/// counting costs no more than on one thread. A value made on one thread
/// can be freed on another, as when threads share a graph: the counts then
/// tell how many are alive only summed over every thread that made or
/// freed one, with wrapping arithmetic, since one thread's count can fall
/// below zero. [`peak`](crate::count::peak) is meaningful only on a thread
/// whose count has never fallen below zero.
#[cfg(any(test, feature = "count-cells"))]
pub mod count {
    use std::cell::Cell;

    thread_local! {
        static LIVE: Cell<usize> = const { Cell::new(0) };
        static PEAK: Cell<usize> = const { Cell::new(0) };
        static CALLS: Cell<usize> = const { Cell::new(0) };
    }

    /// Counts a call, made when its result was first needed, that this
    /// thread began computing.
    pub(crate) fn call_begun() {
        CALLS.with(|calls| calls.set(calls.get() + 1));
    }

    /// How many calls made when their results were first needed, such as
    /// the calls of a list's `filter` test, this thread has begun
    /// computing. Each lazy value is computed once, so this counts how
    /// often such work was done, whichever thread did it.
    #[cfg(feature = "count-cells")]
    pub fn calls() -> usize {
        CALLS.with(Cell::get)
    }

    pub(super) fn made() {
        LIVE.with(|live| {
            let now = live.get().wrapping_add(1);
            live.set(now);
            PEAK.with(|peak| peak.set(peak.get().max(now)));
        });
    }

    pub(super) fn freed() {
        LIVE.with(|live| live.set(live.get().wrapping_sub(1)));
    }

    /// How many lazy values made on this thread are alive, less those made
    /// on other threads that this thread has freed: see [the module
    /// documentation](self).
    pub fn live() -> usize {
        LIVE.with(Cell::get)
    }

    /// The most lazy values made on this thread that were alive at once
    /// since [`reset_peak`].
    #[cfg(feature = "count-cells")]
    pub fn peak() -> usize {
        PEAK.with(Cell::get)
    }

    /// Starts measuring [`peak`] again from now.
    #[cfg(feature = "count-cells")]
    pub fn reset_peak() {
        PEAK.with(|peak| peak.set(live()));
    }

    /// Takes this thread's count since it was `before` back to `before`,
    /// and returns what it took, for a thread that did work for another
    /// to give the other, with [`give`].
    #[cfg(feature = "cut-check")]
    pub(crate) fn take_since(before: usize) -> usize {
        let taken = live().wrapping_sub(before);
        LIVE.with(|live| live.set(before));
        taken
    }

    /// Adds `taken`, what [`take_since`] took on a thread that did work for
    /// this one, to this thread's count. The peak counts it as alive at
    /// once, after the work: what was alive at once during the work, on the
    /// other thread, is not seen.
    #[cfg(feature = "cut-check")]
    pub(crate) fn give(taken: usize) {
        LIVE.with(|live| {
            let now = live.get().wrapping_add(taken);
            live.set(now);
            PEAK.with(|peak| peak.set(peak.get().max(now)));
        });
    }
}
