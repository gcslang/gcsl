//! What computes the rest of a list whose length is not known yet.
//!
//! A list's rest is a lazy value in the state [`State::Rest`], whose
//! computation is one of the steps here: the machine runs it with tasks of
//! its own (`eval/lists.rs`), and its value is a list, which can have a
//! rest of its own. Each step computes as little as it can: `Filter` tests
//! items until one passes, and gives that one, while `Map`, `Join`,
//! `Window` and `Convert` give a whole part of their source at once, since
//! knowing a part of a list's length costs them nothing more.
//!
//! A step's source is a list, held as a value, with the position in its
//! known items the step starts at, or a lazy value whose value is a list.
//! A step that uses up a part of its source moves on to that part's rest,
//! so no step walks its source's chain from the start again.
//!
//! A step holds only lazy values, lists, functions and numbers, so a rest
//! keeps only what existed when it was made, and lazy values still never
//! form a cycle: see [`crate::lazy`].
//!
//! [`State::Rest`]: crate::lazy::State::Rest

use std::sync::Arc;

use gcsl2_diagnostics::Span;

use crate::ir::{Coercion, Program};
use crate::lazy::Lazy;
use crate::value::{Function, List, PreviousWindow, Value};

/// How a rest is computed, and the code it is reported at.
#[derive(Clone)]
pub(crate) struct Making {
    pub(crate) step: Step,
    pub(crate) span: Span,
}

/// How the items of a list's rest are found.
#[derive(Clone)]
pub(crate) enum Step {
    /// A call of `f` for each item of the list `source` gives.
    Map { source: Lazy, f: Function },
    /// The known items of `source` from `from`, and the items after them,
    /// that pass `test`.
    Filter {
        source: List,
        from: usize,
        test: Function,
    },
    /// The items of the list `first` gives, then those of each of `then`.
    Join { first: Lazy, then: Box<[List]> },
    /// The items of `source` from `from`, after skipping `skip`, and at
    /// most `take` of them.
    Window {
        source: List,
        from: usize,
        skip: usize,
        take: Option<usize>,
    },
    /// Lists of `size` items of `source` from `from`: one after another,
    /// the last perhaps shorter, or, for `windows`, every run of `size`
    /// neighbours.
    Chunks {
        source: List,
        from: usize,
        size: usize,
        windows: bool,
        /// Reuse the overlap if it is still live. The source and start
        /// above are always the authoritative recipe.
        previous: Option<Arc<PreviousWindow>>,
    },
    /// The items an iterator gives: `pull` called with `iterator` gives
    /// `[item, rest]`, or `none` at the end.
    Pull { iterator: Lazy, pull: Function },
    /// The items of the list `source` gives, each converted.
    Convert {
        source: Lazy,
        coercion: Arc<Coercion>,
    },
}

impl Step {
    /// The lazy values it holds, without the values its functions
    /// capture.
    pub(crate) fn inputs(&self) -> Vec<Lazy> {
        match self {
            Step::Map { source, .. } | Step::Convert { source, .. } => vec![source.clone()],
            Step::Pull { iterator, .. } => vec![iterator.clone()],
            Step::Filter { source, .. }
            | Step::Window { source, .. }
            | Step::Chunks { source, .. } => source.parts().cloned().collect(),
            Step::Join { first, then } => std::iter::once(first.clone())
                .chain(then.iter().flat_map(|list| list.parts().cloned()))
                .collect(),
        }
    }

    /// How many recipes deep what it holds is.
    pub(crate) fn inputs_depth(&self) -> u32 {
        let function = match self {
            Step::Map { f, .. } => Some(f),
            Step::Filter { test, .. } => Some(test),
            Step::Pull { pull, .. } => Some(pull),
            _ => None,
        };
        let held = match self {
            Step::Map { source, .. } | Step::Convert { source, .. } => source.depth(),
            Step::Pull { iterator, .. } => iterator.depth(),
            // Each rest a step makes holds the same list, so its slots are
            // counted once, not by each rest: see `List::held_depth`.
            Step::Filter { source, .. }
            | Step::Window { source, .. }
            | Step::Chunks { source, .. } => source.held_depth(),
            Step::Join { first, then } => then
                .iter()
                .map(List::held_depth)
                .max()
                .unwrap_or(0)
                .max(first.depth()),
        };
        let captured = function.map_or(0, |function| {
            function
                .outer()
                .iter()
                .chain(function.this())
                .map(Lazy::depth)
                .max()
                .unwrap_or(0)
        });
        held.max(captured)
    }

    /// The lazy values it holds that nothing else holds through it, taken
    /// out, for [`crate::lazy::dismantle`].
    pub(crate) fn take_inputs(&mut self) -> Vec<Lazy> {
        let empty = || List::new(Vec::new());
        let list = |list: &mut List| Value::List(std::mem::replace(list, empty())).into_parts();
        let lazy = |lazy: &mut Lazy| std::mem::replace(lazy, Lazy::placeholder());
        match self {
            Step::Map { source, .. } | Step::Convert { source, .. } => vec![lazy(source)],
            Step::Pull { iterator, .. } => vec![lazy(iterator)],
            Step::Filter { source, .. }
            | Step::Window { source, .. }
            | Step::Chunks { source, .. } => list(source),
            Step::Join { first, then } => {
                let mut taken = vec![lazy(first)];
                for part in then.iter_mut() {
                    taken.extend(list(part));
                }
                taken
            }
        }
    }
}

/// Whether calling `function` can fail, as far as the checker knows: what
/// it marked its body's entry with. A body with no entry is taken to fail.
pub(crate) fn calling_fails(program: &Program, function: &Function) -> bool {
    let (fragment, body) = function.body();
    let code = program.fragment(fragment);
    code.body(body)
        .entry_node()
        .is_none_or(|entry| code.node_fails(entry))
}
