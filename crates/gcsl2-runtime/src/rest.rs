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
//! A step holds only lazy values, lists, functions, ranges and numbers.
//! A rest therefore keeps only what existed when it was made, and lazy
//! values still never form a cycle: see [`crate::lazy`].
//!
//! [`State::Rest`]: crate::lazy::State::Rest

use std::sync::Arc;

use crate::ir::{Coercion, Program};
use crate::lazy::Lazy;
use crate::value::{Function, List, PreviousWindow, Value};

mod joins;
pub(crate) use joins::JoinTail;

/// A direct range step creates a fresh, already computed range. It fits
/// in the space the other steps need, with no lazy cell, locks or inputs
/// of its own. An iterator returned by user code keeps its original cell
/// even if it happens to contain a range.
#[derive(Clone)]
pub(crate) enum IteratorState {
    Lazy(Lazy),
    Range(Value),
}

impl IteratorState {
    pub(crate) fn computed(&self) -> Option<&Value> {
        match self {
            Self::Lazy(lazy) => lazy.computed(),
            Self::Range(range) => Some(range),
        }
    }

    /// The ordinary argument, for fallback calls and fingerprinting.
    pub(crate) fn argument(&self) -> Lazy {
        match self {
            Self::Lazy(lazy) => lazy.clone(),
            Self::Range(range) => Lazy::done(range.clone()),
        }
    }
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
    Join { first: Lazy, then: JoinTail },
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
    Pull {
        iterator: IteratorState,
        pull: Function,
    },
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
            Step::Pull {
                iterator: IteratorState::Lazy(iterator),
                ..
            } => vec![iterator.clone()],
            Step::Pull { .. } => Vec::new(),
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
            Step::Pull {
                iterator: IteratorState::Lazy(iterator),
                ..
            } => iterator.depth(),
            Step::Pull { .. } => 0,
            // Each rest a step makes holds the same list, so its slots are
            // counted once, not by each rest: see `List::held_depth`.
            Step::Filter { source, .. }
            | Step::Window { source, .. }
            | Step::Chunks { source, .. } => source.held_depth(),
            Step::Join { first, then } => then.held_depth().max(first.depth()),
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
    pub(crate) fn into_inputs(self, taken: &mut Vec<Lazy>) {
        match self {
            Step::Map { source, .. } | Step::Convert { source, .. } => taken.push(source),
            Step::Pull {
                iterator: IteratorState::Lazy(iterator),
                ..
            } => taken.push(iterator),
            Step::Pull { .. } => {}
            Step::Filter { source, .. }
            | Step::Window { source, .. }
            | Step::Chunks { source, .. } => Value::List(source).into_parts(taken),
            Step::Join { first, mut then } => {
                taken.push(first);
                then.take_inputs(taken);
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

#[cfg(test)]
#[test]
fn an_inline_range_keeps_the_same_pull_identity() {
    use crate::ir::{NodeKind, ProgramBuilder};
    use crate::operation::tests::{int, place};
    use crate::{Graph, LazyValue, Range, Run, RunStop};

    // Every rest holds a step. Saving the range must not make other steps larger.
    assert!(std::mem::size_of::<Step>() <= 48);
    let mut builder = ProgramBuilder::new();
    let body = builder.begin_body(1);
    let entry = builder.add(NodeKind::Const(Value::None), place(0));
    builder.set_entry(body, entry);
    builder.end_body();
    let root = int(&mut builder, 0);
    let graph = Arc::new(Graph::new(builder.finish(root)));
    let pull = Function::new(
        "end".into(),
        (graph.program().entry(), body),
        Box::new([]),
        None,
        false,
    );
    let rest = |iterator| {
        let step = Step::Pull {
            iterator,
            pull: pull.clone(),
        };
        LazyValue(Lazy::rest(step, place(1), None, false))
    };
    let bounds = Range {
        start: Some(5.into()),
        end: Some(0.into()),
        inclusive: true,
    };
    for value in [
        Value::Range(bounds.clone()),
        bounds.stepped((-2).into()).unwrap(),
    ] {
        let ordinary = rest(IteratorState::Lazy(Lazy::done(value.clone())));
        let id = graph.identity(&ordinary);
        let pending = rest(IteratorState::Range(value.clone()));
        assert_eq!(id, graph.identity(&pending));
        // A non-prelude pull still makes the call, which gives no items.
        let kept = rest(IteratorState::Range(value));
        let RunStop::Finished(Ok(list)) = Run::for_value(graph.clone(), kept.clone(), true).step()
        else {
            panic!("pull failed")
        };
        assert_eq!(list.to_string(), "[]");
        assert_eq!(id, graph.identity(&kept));
    }
}
