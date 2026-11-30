//! Values that are computed when first needed.
//!
//! Every binding and every field holds a [`Lazy`]: the value, if it has
//! been computed, or what computes it, if not. This is the language's first
//! kind of future. Pure code is lazy, so a value nobody needs is never
//! computed, and a value needed many times is computed once.
//!
//! A pending lazy value refers to the [`Frame`] whose slot it fills, but
//! does not keep it alive: frames hold lazy values, and lazy values holding
//! frames would form cycles that are never freed. An evaluation keeps its
//! frames alive while it runs, and computes its result in full before it
//! returns, so no lazy value that escapes it is still pending. Futures that
//! outlive their evaluation, such as those a host is handed, will need more
//! than this; see the effect contract's open question on values crossing
//! the boundary.

use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use crate::ir::{BodyId, Slot, SlotRef};
use crate::value::Value;

/// A value that may not be computed yet. Clones share it: computing one
/// computes them all.
#[derive(Clone)]
pub(crate) struct Lazy(Arc<Mutex<State>>);

pub(crate) enum State {
    /// Not computed: the slot of `frame` whose initializer computes it.
    Pending { frame: Weak<Frame>, slot: Slot },
    /// Being computed.
    Running,
    /// Computed.
    Done(Value),
}

impl Lazy {
    fn pending(frame: Weak<Frame>, slot: Slot) -> Self {
        Self(Arc::new(Mutex::new(State::Pending { frame, slot })))
    }

    /// A value already computed.
    pub(crate) fn done(value: Value) -> Self {
        Self(Arc::new(Mutex::new(State::Done(value))))
    }

    /// The state, locked.
    pub(crate) fn lock(&self) -> MutexGuard<'_, State> {
        // A lock is only held to read or replace the state, which cannot
        // panic, so it is never poisoned.
        self.0
            .lock()
            .expect("a lazy value's lock is never poisoned")
    }

    /// The value, if it has been computed.
    pub(crate) fn value(&self) -> Option<Value> {
        match &*self.lock() {
            State::Done(value) => Some(value.clone()),
            State::Pending { .. } | State::Running => None,
        }
    }

    /// The value, if this is the last reference to it and it has been
    /// computed. Dropping deeply nested values uses this to take them apart
    /// without recursing.
    pub(crate) fn into_unique_value(self) -> Option<Value> {
        let state = Arc::try_unwrap(self.0).ok()?;
        match state
            .into_inner()
            .expect("a lazy value's lock is never poisoned")
        {
            State::Done(value) => Some(value),
            State::Pending { .. } | State::Running => None,
        }
    }

    /// Records the computed value.
    pub(crate) fn fill(&self, value: Value) {
        let mut state = self.lock();
        debug_assert!(
            matches!(*state, State::Running),
            "only a value being computed is filled"
        );
        *state = State::Done(value);
    }
}

impl fmt::Debug for Lazy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0.try_lock().as_deref() {
            Ok(State::Done(value)) => write!(f, "Lazy({value:?})"),
            Ok(State::Pending { slot, .. }) => write!(f, "Lazy(pending {slot:?})"),
            Ok(State::Running) => f.write_str("Lazy(running)"),
            Err(_) => f.write_str("Lazy(locked)"),
        }
    }
}

/// The bindings of one run of a body of code: a slot for each, holding its
/// lazy value, and the frame of the code around it.
pub(crate) struct Frame {
    body: BodyId,
    parent: Option<Arc<Frame>>,
    slots: Box<[Lazy]>,
}

impl Frame {
    /// A frame for a run of `body`, of `slots` slots, inside `parent`. The
    /// first slots are `inputs`; the rest are pending.
    pub(crate) fn new(
        body: BodyId,
        parent: Option<Arc<Frame>>,
        inputs: Vec<Lazy>,
        slots: usize,
    ) -> Arc<Self> {
        debug_assert!(inputs.len() <= slots, "more inputs than slots");
        Arc::new_cyclic(|frame| {
            let first = inputs.len();
            let mut all = inputs;
            all.extend((first..slots).map(|index| Lazy::pending(frame.clone(), Slot::new(index))));
            Frame {
                body,
                parent,
                slots: all.into_boxed_slice(),
            }
        })
    }

    /// The body this frame runs.
    pub(crate) fn body(&self) -> BodyId {
        self.body
    }

    /// The lazy value in `slot`, of this frame or one around it.
    pub(crate) fn slot(&self, slot: SlotRef) -> &Lazy {
        let mut frame = self;
        for _ in 0..slot.up {
            frame = frame
                .parent
                .as_deref()
                .expect("code refers only to the frames around it");
        }
        &frame.slots[slot.slot.index()]
    }
}
