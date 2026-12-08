//! Keys that follow `Equatable`: a key holding a value of a type that says
//! what it is compared by is encoded by what that value's `equalBy()`
//! gives, so that two keys are the same when `==` says they are.
//!
//! The projections are computed when the key is, in rounds: those of the
//! values the key holds, then those of the values each projection holds,
//! until none is left. Each is kept on its value ([`Marked::projection`]),
//! once every one is computed, and the key's encoding reads them there.

use std::sync::Arc;

use gcsl2_diagnostics::Span;

use super::{Machine, Task, passes};
use crate::error::{ErrorKind, EvalError};
use crate::ir::{NodeId, NodeKind, TypeTest};
use crate::lazy::Lazy;
use crate::value::{Function, MarkId, Marked, Value};

/// A key whose values' projections are being computed: see
/// [`Machine::key_by`].
pub(super) struct KeyWalk {
    /// The key.
    value: Value,
    /// The function that gives a value's `equalBy()`.
    project: Function,
    /// The tests a value passes if its type says what it is compared by.
    tests: Arc<[TypeTest]>,
    /// Where the key is computed.
    span: Span,
    /// The values whose projections are being computed, in the order they
    /// were forced, each with the marks of the projections it is inside.
    asked: Vec<(Arc<Marked>, Vec<MarkId>)>,
    /// The projections computed, kept on their values once all are.
    found: Vec<(Arc<Marked>, Value)>,
}

/// How keys follow `Equatable`: the function that gives a value's
/// `equalBy()`, and the tests a value passes if its type says what it is
/// compared by.
#[derive(Clone)]
pub(super) struct KeysBy {
    project: Function,
    tests: Arc<[TypeTest]>,
}

impl Machine<'_> {
    /// Starts finding the projections the key of key node `id` needs: the
    /// key, computed in full, is on the top of the value stack, and the
    /// function that gives a value's `equalBy()` under it.
    pub(super) fn key_by(&mut self, id: NodeId) {
        let node = self.code().node(id);
        let NodeKind::KeyBy { by, .. } = &node.kind else {
            unreachable!("only a key node gives a key");
        };
        let (tests, span) = (by.tests.clone(), node.span);
        let value = self.pop();
        let Value::Function(project) = self.pop().plain() else {
            unreachable!("the checker gives a key node a function that projects");
        };
        self.walk_key_from(value, KeysBy { project, tests }, span);
    }

    /// Finds the projections `value`, a key computed in full, needs, as
    /// `by` says, and gives it once they are kept on their values.
    pub(super) fn walk_key_from(&mut self, value: Value, by: KeysBy, span: Span) {
        let KeysBy { project, tests } = by;
        let mut walk = Box::new(KeyWalk {
            value: value.clone(),
            project,
            tests,
            span,
            asked: Vec::new(),
            found: Vec::new(),
        });
        if let Err(error) = self.walk_key(&mut walk, value, &[]) {
            self.tasks.push(Task::Fail(Box::new(error)));
            return;
        }
        self.ask_projections(walk);
    }

    /// Takes the projections `walk` asked for off the value stack, and asks
    /// for those of the values they hold, or gives the key if none is left.
    pub(super) fn key_step(&mut self, mut walk: Box<KeyWalk>) {
        let computed = self.values.split_off(self.values.len() - walk.asked.len());
        let asked = std::mem::take(&mut walk.asked);
        for ((marked, mut chain), projection) in asked.into_iter().zip(computed) {
            chain.push(marked.mark.id.clone());
            walk.found.push((marked, projection.clone()));
            if let Err(error) = self.walk_key(&mut walk, projection, &chain) {
                self.tasks.push(Task::Fail(Box::new(error)));
                return;
            }
        }
        self.ask_projections(walk);
    }

    /// Forces the projections `walk` asks for, each in full, under a step
    /// that takes them; or, if it asks for none, keeps each projection on
    /// its value and gives the key.
    fn ask_projections(&mut self, walk: Box<KeyWalk>) {
        if walk.asked.is_empty() {
            for (marked, projection) in walk.found {
                // Another key may have found it first: it is the same.
                let _ = marked.projection.set(projection);
            }
            self.values.push(walk.value);
            return;
        }
        let calls: Vec<Lazy> = walk
            .asked
            .iter()
            .map(|(marked, _)| {
                Lazy::call(
                    walk.project.clone(),
                    vec![Some(Lazy::done(Value::Marked(marked.clone())))],
                    walk.span,
                    self.context.clone(),
                    true,
                )
            })
            .collect();
        self.tasks.push(Task::KeyStep(walk));
        // The first is forced first, and so is deepest on the value stack.
        for call in calls.into_iter().rev() {
            self.tasks.push(Task::Complete);
            self.force_later(call);
        }
    }

    /// Finds, in `value`, which is computed in full, the values whose
    /// projections `walk` must ask for, inside the projections of values of
    /// the types `chain` marks. A projection that holds a value of one of
    /// those types again would go on without end, and one that holds a
    /// value that cannot be a key cannot be one.
    fn walk_key(
        &self,
        walk: &mut KeyWalk,
        value: Value,
        chain: &[MarkId],
    ) -> Result<(), EvalError> {
        let mut pending = vec![value];
        while let Some(part) = pending.pop() {
            match &part {
                Value::Marked(marked)
                    if walk
                        .tests
                        .iter()
                        .any(|test| passes(self.program, test, &part)) =>
                {
                    if chain.contains(&marked.mark.id) {
                        let kind = ErrorKind::EqualityLoop {
                            name: marked.mark.shown.clone(),
                        };
                        return Err(EvalError::new(kind, walk.span));
                    }
                    let known = marked.projection.get().is_some()
                        || walk
                            .asked
                            .iter()
                            .any(|(asked, _)| Arc::ptr_eq(asked, marked))
                        || walk
                            .found
                            .iter()
                            .any(|(found, _)| Arc::ptr_eq(found, marked));
                    if !known {
                        walk.asked.push((marked.clone(), chain.to_vec()));
                    }
                }
                Value::Marked(marked) => pending.push(marked.value.clone()),
                Value::List(list) => pending.extend(list.parts().filter_map(Lazy::value)),
                Value::Object(object) => {
                    pending.extend(object.fields().iter().filter_map(Lazy::value));
                }
                Value::Range(_) | Value::Function(_) | Value::Type(_) if !chain.is_empty() => {
                    let what = match part {
                        Value::Range(_) => "a range",
                        Value::Function(_) => "a callable",
                        _ => "a type",
                    };
                    let kind = ErrorKind::InvalidArgument {
                        parameter: "key".into(),
                        reason: format!("`equalBy()` gave {what}, which cannot be a key").into(),
                    };
                    return Err(EvalError::new(kind, walk.span));
                }
                _ => {}
            }
        }
        Ok(())
    }
}
