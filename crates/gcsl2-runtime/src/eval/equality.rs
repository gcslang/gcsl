//! Comparing lazy values and searching lists. Length and key mismatches
//! can decide equality before a single list item or field is forced.
//! Pairs are stacked in reverse so the first items are compared first.

use std::cmp::Ordering;
use std::sync::Arc;

use gcsl2_diagnostics::Span;

use super::{Machine, Task, lists, passes};
use crate::error::{ErrorKind, EvalError};
use crate::ir::{CmpOp, NodeId, NodeKind, TypeTest};
use crate::lazy::Lazy;
use crate::value::{Cursor, Function, MarkId, Next, Value};

/// Pairs of values still to compare for equality.
pub(super) struct Equal {
    /// The pairs, the next last.
    pub(super) pairs: Vec<(Lazy, Lazy)>,
    /// Whether to push the opposite of the answer, as for `!=`.
    pub(super) negate: bool,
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

/// A search for a value among a list's items.
pub(super) struct Contains {
    needle: Lazy,
    /// The item to look at next.
    items: Cursor,
    /// Whether to push the opposite of the answer, as for `not in`.
    pub(super) negate: bool,
    /// How items of types that say what they are compared by are
    /// compared, if any can be met.
    by: Option<Arc<Projection>>,
}

impl Machine<'_> {
    pub(super) fn start_equality(&mut self, id: NodeId) {
        let node = self.code().node(id);
        let (negate, tests) = match &node.kind {
            NodeKind::Compare(op, ..) => (*op == CmpOp::Ne, None),
            NodeKind::EqualBy { negate, by, .. } => (*negate, Some(by.tests.clone())),
            _ => unreachable!("only comparisons compare for equality"),
        };
        let span = node.span;
        let right = self.pop();
        let left = self.pop();
        let by = tests.map(|tests| self.projection(tests, span));
        if let Some(same) = scalar_equal(&left, &right) {
            self.values.push(Value::Bool(same != negate));
        } else {
            let pair = (Lazy::done(left), Lazy::done(right));
            self.tasks
                .push(Task::Equal(Equal::new(vec![pair], negate, by)));
        }
    }

    pub(super) fn next_pair(&mut self, mut equal: Equal) {
        match equal.pairs.pop() {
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
        }
    }

    pub(super) fn start_contains(&mut self, id: NodeId) {
        let node = self.code().node(id);
        let NodeKind::Contains { negate, by, .. } = &node.kind else {
            unreachable!("only `in` looks in lists");
        };
        let (negate, tests, span) = (*negate, by.as_ref().map(|by| by.tests.clone()), node.span);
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

    /// Search a bounded run of already computed scalars before yielding
    /// to the machine again. Any pending item or structural comparison
    /// takes the usual path, with this cursor poised at the next item.
    pub(super) fn contains_next(&mut self, mut contains: Contains) {
        let needle = contains
            .needle
            .computed()
            .expect("a search starts with its value");
        for _ in 0..32 {
            let item = match contains.items.next() {
                Next::Item(item) => item,
                Next::End => {
                    self.values.push(Value::Bool(contains.negate));
                    return;
                }
                Next::Need(rest) => {
                    self.tasks.push(Task::ContainsNext(contains));
                    self.tasks.push(Task::Discard);
                    self.force(&rest);
                    return;
                }
            };
            if let Some(value) = item.computed()
                && let Some(same) = scalar_equal(needle, value)
            {
                if same {
                    self.values.push(Value::Bool(!contains.negate));
                    return;
                }
                continue;
            }
            let pair = (contains.needle.clone(), item);
            let by = contains.by.clone();
            self.tasks.push(Task::ContainsCheck(contains));
            self.tasks
                .push(Task::Equal(Equal::new(vec![pair], false, by)));
            return;
        }
        self.tasks.push(Task::ContainsNext(contains));
    }

    /// Compares the values of the pair `equal` last took, which are on the
    /// top of the value stack, then goes on with the rest.
    pub(super) fn equal_step(&mut self, mut equal: Equal) {
        let right = self.pop();
        let left = self.pop();
        // A range cannot be compared, which the checker sees everywhere but
        // in what an `equalBy()` gives, whose type is `Any`. Two ranges
        // compared there are a mistake, and not merely unequal: a value
        // would not equal itself.
        if !equal.projecting.is_empty()
            && (left.range_parts().is_some() || right.range_parts().is_some())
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
            _ => values_equal(&left, &right),
        };
        if same {
            self.tasks.push(Task::Equal(equal));
        } else {
            self.values.push(Value::Bool(equal.negate));
        }
    }
}

/// A scalar can match only another scalar. In particular, it never
/// matches a marked value with the same payload. This shortcut is for
/// top-level pairs only: inside an `equalBy` projection the machine
/// must also check for invalid ranges and recursion.
fn scalar_equal(left: &Value, right: &Value) -> Option<bool> {
    let scalar = |v: &Value| {
        matches!(
            v,
            Value::Int(_)
                | Value::Float(_)
                | Value::Bool(_)
                | Value::None
                | Value::String(_)
                | Value::Bytes(_)
        )
    };
    (scalar(left) || scalar(right)).then(|| values_equal(left, right))
}

/// Whether two scalar values are equal. An integer equals a
/// float of the same value; values of different kinds are never equal.
pub(crate) fn values_equal(left: &Value, right: &Value) -> bool {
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
