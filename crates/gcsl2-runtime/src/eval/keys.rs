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
use crate::ir::{GatherMode, NodeId, NodeKind, TypeTest};
use crate::key::Key;
use crate::lazy::Lazy;
use crate::value::{Cursor, FieldName, Function, Gathered, List, MarkId, Marked, Next, Value};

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

/// An object being made of a list of `[key, value]` pairs: see
/// [`NodeKind::Gather`].
pub(super) struct Gathering {
    /// The pair to take next.
    items: Cursor,
    mode: GatherMode,
    fields: Gathered,
    /// For [`GatherMode::Group`], the values of each field's pairs.
    groups: Vec<Vec<Lazy>>,
    by: Option<KeysBy>,
    /// Where the object is made.
    span: Span,
    /// The value of the pair whose key is being computed.
    value: Option<Lazy>,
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

    /// Starts making the object of gather node `id`: its list of pairs is
    /// on the top of the value stack, and under it, if keys follow
    /// `Equatable`, the function that projects.
    pub(super) fn gather(&mut self, id: NodeId) {
        let node = self.code().node(id);
        let NodeKind::Gather { mode, by, .. } = &node.kind else {
            unreachable!("only a gather node gathers");
        };
        let (mode, tests, span) = (*mode, by.as_ref().map(|by| by.tests.clone()), node.span);
        let Value::List(pairs) = self.pop().plain() else {
            unreachable!("the checker gives a gather node a list");
        };
        let by = tests.map(|tests| {
            let Value::Function(project) = self.pop().plain() else {
                unreachable!("the checker gives a gather node a function that projects");
            };
            KeysBy { project, tests }
        });
        self.tasks.push(Task::GatherNext(Box::new(Gathering {
            items: Cursor::new(&pairs),
            mode,
            fields: Gathered::default(),
            groups: Vec::new(),
            by,
            span,
            value: None,
        })));
    }

    /// Takes the next pair of `gathering`, or makes the object if there are
    /// no more.
    pub(super) fn gather_next(&mut self, mut gathering: Box<Gathering>) {
        match gathering.items.next() {
            Next::Item(pair) => {
                self.tasks.push(Task::GatherPair(gathering));
                self.force_later(pair);
            }
            Next::End => {
                let object = match gathering.mode {
                    GatherMode::Group => gathering.fields.finish_with(
                        gathering
                            .groups
                            .into_iter()
                            .map(|items| Lazy::done(Value::List(List::new(items))))
                            .collect(),
                    ),
                    _ => gathering.fields.finish(),
                };
                self.values.push(Value::Object(object));
            }
            Next::Need(rest) => {
                self.tasks.push(Task::GatherNext(gathering));
                self.tasks.push(Task::Discard);
                self.force(&rest);
            }
        }
    }

    /// Takes the pair just computed off the value stack, and computes its
    /// key in full.
    pub(super) fn gather_pair(&mut self, mut gathering: Box<Gathering>) {
        let Value::List(pair) = self.pop().plain() else {
            unreachable!("the checker guarantees pairs");
        };
        let items = pair.finished().unwrap_or(pair.known());
        let (key, value) = (items[0].clone(), items[1].clone());
        gathering.value = Some(value);
        let by = gathering.by.clone();
        let span = gathering.span;
        self.tasks.push(Task::GatherKey(gathering));
        if let Some(by) = by {
            self.tasks.push(Task::WalkKey(Box::new((by, span))));
        }
        self.tasks.push(Task::Complete);
        self.force_later(key);
    }

    /// Takes the key just computed off the value stack, and adds its pair.
    pub(super) fn gather_key(&mut self, mut gathering: Box<Gathering>) -> Result<(), EvalError> {
        let key = Key::from_value(self.pop());
        let value = gathering
            .value
            .take()
            .expect("a pair's value waits for its key");
        let found = gathering.fields.position(&key);
        match (gathering.mode, found) {
            (GatherMode::Distinct, Some(_)) => {
                let kind = ErrorKind::DuplicateKey { key: key.written() };
                return Err(EvalError::new(kind, gathering.span));
            }
            (GatherMode::Group, Some(position)) => gathering.groups[position].push(value),
            (GatherMode::Group, None) => {
                gathering
                    .fields
                    .put(FieldName::keyed(key), Lazy::done(Value::None));
                gathering.groups.push(vec![value]);
            }
            _ => {
                gathering.fields.put(FieldName::keyed(key), value);
            }
        }
        self.tasks.push(Task::GatherNext(gathering));
        Ok(())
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
                Value::Range(_) | Value::SteppedRange(_) | Value::Function(_) | Value::Type(_)
                    if !chain.is_empty() =>
                {
                    let what = match part {
                        Value::Range(_) | Value::SteppedRange(_) => "a range",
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
