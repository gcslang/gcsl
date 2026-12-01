//! Values that are computed when first needed.
//!
//! Every binding and every field holds a [`Lazy`]: the value, if it has
//! been computed, or what computes it, if not. This is the language's first
//! kind of future. Pure code is lazy, so a value nobody needs is never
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
//! [`Body::captures`]: crate::ir::Body::captures

use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard};

use gcsl2_diagnostics::Span;

use crate::ir::{BodyId, Coercion, Slot, SlotRef};
use crate::value::{Function, Value};

/// A value that may not be computed yet. Clones share it: computing one
/// computes them all.
#[derive(Clone)]
pub(crate) struct Lazy(Arc<Cell>);

/// What a [`Lazy`] shares.
struct Cell {
    state: Mutex<State>,
}

pub(crate) enum State {
    /// Not computed: slot `slot` of a run of body `body`, whose initializer
    /// computes it reading `env`, the lazy values of the slots the
    /// initializer can read, in the order the body's captures list them.
    Pending {
        body: BodyId,
        slot: Slot,
        env: Box<[Lazy]>,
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
        inputs: Vec<Option<Lazy>>,
        span: Span,
    },
    /// Not computed: `source`, and if that is a function in an object that
    /// is not bound, bound to `object`. Reported at `span`.
    Bind {
        source: Option<Lazy>,
        object: Lazy,
        span: Span,
    },
    /// Being computed, by the code at the span.
    Running(Span),
    /// Computed.
    Done(Value),
}

impl Drop for State {
    fn drop(&mut self) {
        match self {
            State::Pending { env, .. } => dismantle(std::mem::take(env).into_vec()),
            State::Coerce { source, .. } => dismantle(source.take().into_iter().collect()),
            State::Call { inputs, .. } => {
                dismantle(std::mem::take(inputs).into_iter().flatten().collect());
            }
            State::Bind { source, .. } => dismantle(source.take().into_iter().collect()),
            State::Running(_) | State::Done(_) => {}
        }
    }
}

impl Lazy {
    fn new(state: State) -> Self {
        #[cfg(any(test, feature = "count-cells"))]
        count::made();
        Self(Arc::new(Cell {
            state: Mutex::new(state),
        }))
    }

    /// A value that slot `slot` of a run of `body` computes, reading `env`.
    pub(crate) fn pending(body: BodyId, slot: Slot, env: Box<[Lazy]>) -> Self {
        Self::new(State::Pending { body, slot, env })
    }

    /// A value that stands in for an argument left out, until the default
    /// that replaces it is made. It is never read.
    pub(crate) fn placeholder() -> Self {
        Self::done(Value::None)
    }

    /// A value already computed.
    pub(crate) fn done(value: Value) -> Self {
        Self::new(State::Done(value))
    }

    /// A call of `function` with `inputs`, made at `span`, run when its
    /// result is first needed.
    pub(crate) fn call(function: Function, inputs: Vec<Option<Lazy>>, span: Span) -> Self {
        Self::new(State::Call {
            function,
            inputs,
            span,
        })
    }

    /// `source`, bound to `object` if it is a function in an object that is
    /// not bound, when it is first needed.
    pub(crate) fn bind(source: Lazy, object: Lazy, span: Span) -> Self {
        Self::new(State::Bind {
            source: Some(source),
            object,
            span,
        })
    }

    /// `source`, converted with `coercion` when it is first needed.
    pub(crate) fn coerce(source: Lazy, coercion: Arc<Coercion>, span: Span) -> Self {
        Self::new(State::Coerce {
            source: Some(source),
            coercion,
            span,
        })
    }

    /// The state, locked.
    pub(crate) fn lock(&self) -> MutexGuard<'_, State> {
        // A lock is only held to read or replace the state, which cannot
        // panic, so it is never poisoned.
        self.0
            .state
            .lock()
            .expect("a lazy value's lock is never poisoned")
    }

    /// Whether two lazy values are the same one.
    pub(crate) fn same(&self, other: &Lazy) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// The value, if it has been computed.
    pub(crate) fn value(&self) -> Option<Value> {
        match &*self.lock() {
            State::Done(value) => Some(value.clone()),
            State::Pending { .. }
            | State::Coerce { .. }
            | State::Call { .. }
            | State::Bind { .. }
            | State::Running(_) => None,
        }
    }

    /// Records the computed value.
    pub(crate) fn fill(&self, value: Value) {
        let mut state = self.lock();
        debug_assert!(
            matches!(*state, State::Running(_)),
            "only a value being computed is filled"
        );
        *state = State::Done(value);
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
        match self.0.state.try_lock().as_deref() {
            Ok(State::Done(value)) => write!(f, "Lazy({value:?})"),
            Ok(State::Pending { slot, .. }) => write!(f, "Lazy(pending {slot:?})"),
            Ok(State::Coerce { .. }) => f.write_str("Lazy(converting)"),
            Ok(State::Call { .. }) => f.write_str("Lazy(call)"),
            Ok(State::Bind { .. }) => f.write_str("Lazy(binding)"),
            Ok(State::Running(_)) => f.write_str("Lazy(running)"),
            Err(_) => f.write_str("Lazy(locked)"),
        }
    }
}

/// Drops `values` without recursing, so that dropping objects and lists
/// nested however deeply, or a chain of pending values however long,
/// cannot overflow the stack. Each lazy value that only these hold has what
/// it holds taken out before it is dropped, so that its own `drop` has
/// nothing to do: a computed object's fields, a computed list's items, or
/// a pending value's environment.
pub(crate) fn dismantle(mut values: Vec<Lazy>) {
    while let Some(value) = values.pop() {
        let Ok(mut cell) = Arc::try_unwrap(value.0) else {
            continue;
        };
        let state = cell
            .state
            .get_mut()
            .expect("a lazy value's lock is never poisoned");
        match state {
            State::Pending { env, .. } => values.extend(std::mem::take(env).into_vec()),
            State::Coerce { source, .. } => values.extend(source.take()),
            State::Call { inputs, .. } => {
                values.extend(std::mem::take(inputs).into_iter().flatten())
            }
            State::Bind { source, .. } => values.extend(source.take()),
            State::Done(value) => {
                values.extend(std::mem::replace(value, Value::None).into_parts());
            }
            State::Running(_) => {}
        }
    }
}

/// The slots code can read while it runs: the lazy values of the slots
/// `captures` lists, in the same order.
pub(crate) struct Env<'p> {
    pub(crate) captures: &'p [SlotRef],
    pub(crate) values: Box<[Lazy]>,
}

impl Env<'_> {
    /// The lazy value in `slot`, which must be one the code can read.
    pub(crate) fn slot(&self, slot: SlotRef) -> &Lazy {
        lookup(self.captures, &self.values, slot)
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
) -> Box<[Lazy]> {
    captures
        .iter()
        .map(|slot| match slot.up.checked_sub(1) {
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
        })
        .collect()
}

/// Counts of lazy values on this thread, for measuring how much an
/// evaluation keeps.
#[cfg(any(test, feature = "count-cells"))]
pub mod count {
    use std::cell::Cell;

    thread_local! {
        static LIVE: Cell<usize> = const { Cell::new(0) };
        static PEAK: Cell<usize> = const { Cell::new(0) };
    }

    pub(super) fn made() {
        LIVE.with(|live| {
            let now = live.get() + 1;
            live.set(now);
            PEAK.with(|peak| peak.set(peak.get().max(now)));
        });
    }

    pub(super) fn freed() {
        LIVE.with(|live| live.set(live.get() - 1));
    }

    /// How many lazy values made on this thread are alive.
    pub fn live() -> usize {
        LIVE.with(Cell::get)
    }

    /// The most lazy values made on this thread that were alive at once
    /// since [`reset_peak`].
    pub fn peak() -> usize {
        PEAK.with(Cell::get)
    }

    /// Starts measuring [`peak`] again from now.
    pub fn reset_peak() {
        PEAK.with(|peak| peak.set(live()));
    }
}
