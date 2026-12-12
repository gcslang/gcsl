//! Comparing lazy values and searching lists. Length and key mismatches
//! can decide equality before a single list item or field is forced.
//! Pairs are stacked in reverse so the first items are compared first.

use std::cmp::Ordering;
use std::collections::HashMap;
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
    /// Small comparisons need no index. An ordinary comparison can
    /// revisit a shared subtree once for every path leading to it.
    unindexed: u8,
    compared: Option<Box<Compared>>,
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
            unindexed: 32,
            compared: None,
        }
    }

    /// Only skip pairs whose children have all compared equal. In
    /// particular, even two references to the same object must force
    /// its fields the first time. A field can fail or wait for the host.
    fn reused(&mut self, left: &Value, right: &Value) -> bool {
        // An equalBy projection can run user code on every comparison.
        if self.by.is_some() || self.pairs.is_empty() {
            return false;
        }
        if self.unindexed > 0 {
            self.unindexed -= 1;
            return false;
        }
        let compared = self.compared.get_or_insert_default();
        let pair = Compared::key(left, right);
        if compared.done.contains_key(&pair) {
            return true;
        }
        compared
            .open
            .push((self.pairs.len(), left.clone(), right.clone()));
        false
    }
}

/// Every entry owns the containers that supply its addresses. A pair
/// remains open until the stack returns to its original length. A
/// mismatch or failure discards the whole comparison before that point.
#[derive(Default)]
struct Compared {
    open: Vec<(usize, Value, Value)>,
    done: HashMap<(usize, usize), (Value, Value)>,
}

impl Compared {
    fn key(left: &Value, right: &Value) -> (usize, usize) {
        (
            left.container_address().expect("a container"),
            right.container_address().expect("a container"),
        )
    }

    fn finish(&mut self, remaining: usize) {
        while self
            .open
            .last()
            .is_some_and(|(below, _, _)| *below == remaining)
        {
            let (_, left, right) = self.open.pop().expect("an open comparison");
            // A long flat list of unrelated records should not retain
            // its entire prefix just to detect shared subtrees.
            if self.done.len() == 4096 {
                self.done.clear();
            }
            self.done.insert(Self::key(&left, &right), (left, right));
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
        if let Some(compared) = &mut equal.compared {
            compared.finish(equal.pairs.len());
        }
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
            (Value::Object(object), Value::Object(_))
                if object.fields().len() > 1 && equal.reused(&left, &right) =>
            {
                true
            }
            (Value::Object(left), Value::Object(right)) => {
                if left.fields().len() == right.fields().len() {
                    equal.pairs.reserve(left.fields().len());
                    let mut same = true;
                    for (name, value) in left.shape().fields().iter().zip(left.fields()).rev() {
                        match right.shape().position(&name.key) {
                            Some(at) => equal
                                .pairs
                                .push((value.clone(), right.fields()[at].clone())),
                            None => {
                                same = false;
                                break;
                            }
                        }
                    }
                    same
                } else {
                    false
                }
            }
            (Value::List(items), Value::List(_))
                if (items.known_len() > 1 || items.rest().is_some())
                    && equal.reused(&left, &right) =>
            {
                true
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::Graph;
    use crate::value::List;

    #[test]
    fn comparing_shared_lists_takes_linear_work_and_checks_both_sides() {
        let mut builder = crate::ir::ProgramBuilder::new();
        let root = crate::operation::tests::int(&mut builder, 1);
        let graph = Graph::new(Arc::new(builder.finish(root)));
        let mut machine = Machine::new(&graph, false);
        const DEPTH: usize = 64;
        let tree = |leaf| {
            let mut value = Lazy::done(Value::Bool(leaf));
            for _ in 0..DEPTH {
                value = Lazy::done(Value::List(List::new([value.clone(), value])));
            }
            value
        };
        let a = tree(true);
        let pairs = vec![(a.clone(), tree(false)), (a, tree(true))];
        machine.tasks.clear();
        machine
            .tasks
            .push(Task::Equal(Equal::new(pairs, false, None)));
        let mut steps = 0;
        while let Some(task) = machine.tasks.pop() {
            steps += 1;
            assert!(steps < DEPTH * 40, "repeated a shared list comparison");
            machine.step(task).unwrap();
        }
        assert!(matches!(machine.values.as_slice(), [Value::Bool(false)]));
    }
}
