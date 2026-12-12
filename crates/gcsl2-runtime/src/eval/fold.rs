//! An unobserved succession of lazy integer updates can be kept as the
//! range, the initial value and the code for one update. The loop still
//! produces a lazy field. Only forcing that field needs the initial value,
//! and only asking for its identity hashes the intermediate recipes.

use super::{
    ArithOp, BodyId, EvalError, ExitKind, Fragment, FragmentId, Int, Items, NodeId, NodeKind,
    NumKind, Slot, SlotRef, Span, TraceStep, Value, int_arith, record,
};
use crate::ir::LoopNode;

pub(crate) struct Fold {
    pub(crate) fragment: FragmentId,
    pub(crate) body: BodyId,
    pub(crate) slot: Slot,
    items: Steps,
    pub(super) span: Span,
    pub(super) read: Span,
    code: Vec<Instruction>,
}

/// A nonempty finite progression. The last value is an actual item,
/// even if the written end is exclusive or the step jumps over it.
#[derive(Clone, Copy)]
struct Steps {
    first: i64,
    last: i64,
    by: i64,
}

impl Steps {
    fn new(range: &crate::SteppedRange) -> Option<Self> {
        let (first, end) = range.ends().ok()?;
        let (first, end, by) = (first.to_i64()?, end.to_i64()?, range.by().to_i64()?);
        if (by > 0 && first > end) || (by < 0 && first < end) {
            return None;
        }
        let distance = first
            .abs_diff(end)
            .checked_sub(u64::from(!range.bounds.inclusive))?;
        let offset = distance - distance % by.unsigned_abs();
        let last = if by > 0 {
            first.checked_add_unsigned(offset)?
        } else {
            first.checked_sub_unsigned(offset)?
        };
        Some(Self { first, last, by })
    }

    // Up to 2^64 signed 64-bit terms. Their total, including the sum
    // of 2^64 copies of i64::MIN, always fits in i128.
    fn count(self) -> i128 {
        i128::from(self.first.abs_diff(self.last) / self.by.unsigned_abs()) + 1
    }

    fn sum(self) -> i128 {
        let count = self.count();
        let ends = i128::from(self.first) + i128::from(self.last);
        // Divide the even factor before multiplying. For an odd count
        // the two endpoints differ by an even number of steps.
        if count % 2 == 0 {
            (count / 2) * ends
        } else {
            count * (ends / 2)
        }
    }
}

enum Instruction {
    Item,
    Literal(Int),
    Apply(ArithOp, NodeId, NodeId),
}

impl Fold {
    pub(crate) fn items(&self) -> impl Iterator<Item = i64> {
        let Steps { first, last, by } = self.items;
        std::iter::successors(Some(first), move |&item| (item != last).then(|| item + by))
    }

    pub(crate) fn last(&self) -> i64 {
        self.items.last
    }

    /// Accept only an unconditional update which reads the previous value
    /// first. A call, a conversion, another capture or any choice of exit
    /// needs the ordinary loop machinery.
    pub(super) fn plan(
        fragment: FragmentId,
        code: &Fragment,
        node: &LoopNode,
        items: &Items,
    ) -> Option<Vec<Self>> {
        let Items::Range(range) = items else {
            return None;
        };
        let [exit] = node.exits.as_slice() else {
            return None;
        };
        let count = node.initial.len();
        let body = code.body(node.body);
        if node.collect
            || node.returns
            || count == 0
            || exit.carried.len() != count
            || exit.kind != ExitKind::Next
            || exit.value.is_some()
            || !matches!(&code.node(node.control).kind, NodeKind::Const(Value::Int(n)) if n.to_i64() == Some(0))
            || body.input_count() != 1 + count
            || body.slot_count() != 1 + 2 * count
        {
            return None;
        }
        // Each accumulator must read only its own previous input and
        // the current item. Build all plans before replacing any slot.
        let items = Steps::new(range)?;
        exit.carried
            .iter()
            .enumerate()
            .map(|(i, &slot)| {
                Self::update(fragment, code, node.body, items, slot, Slot::new(1 + i))
            })
            .collect()
    }

    fn update(
        fragment: FragmentId,
        code: &Fragment,
        body: BodyId,
        items: Steps,
        slot: Slot,
        input: Slot,
    ) -> Option<Self> {
        if code.body(body).is_step(slot) {
            return None;
        }
        let root = code.body(body).initializer(slot)?;
        let NodeKind::Arith(op, NumKind::Int, lhs, rhs) = code.node(root).kind else {
            return None;
        };
        let NodeKind::Load(previous) = code.node(lhs).kind else {
            return None;
        };
        if previous != SlotRef::local(input) || op == ArithOp::Div {
            return None;
        }
        let mut operations = Vec::new();
        Self::compile(code, rhs, &mut operations)?;
        operations.push(Instruction::Apply(op, root, rhs));
        Some(Self {
            fragment,
            body,
            slot,
            items,
            span: code.node(root).span,
            read: code.node(lhs).span,
            code: operations,
        })
    }

    /// Cap the work spent looking for a small arithmetic expression,
    /// including repeated visits to shared nodes. Keep the same left to
    /// right evaluation order as the evaluator.
    fn compile(code: &Fragment, rhs: NodeId, out: &mut Vec<Instruction>) -> Option<()> {
        let mut work = vec![(rhs, false)];
        while let Some((id, visited)) = work.pop() {
            if work.len() + out.len() >= 64 {
                return None;
            }
            match &code.node(id).kind {
                NodeKind::Load(slot) if *slot == SlotRef::local(Slot::new(0)) => {
                    out.push(Instruction::Item)
                }
                NodeKind::Const(Value::Int(n)) => out.push(Instruction::Literal(n.clone())),
                &NodeKind::Arith(op, NumKind::Int, left, right) if op != ArithOp::Div => {
                    if visited {
                        out.push(Instruction::Apply(op, id, right));
                    } else {
                        work.extend([(id, true), (right, false), (left, false)]);
                    }
                }
                _ => return None,
            }
        }
        Some(())
    }

    /// Sum additions and subtractions directly only when no intermediate
    /// update could exceed the integer limit. A seed at the limit may fail
    /// before later terms cancel, so keep the original evaluation then.
    fn summed(&self, initial: &Int) -> Option<Int> {
        const { assert!(crate::MAX_INT_BITS > 128) };
        let [
            term,
            Instruction::Apply(op @ (ArithOp::Add | ArithOp::Sub), _, _),
        ] = self.code.as_slice()
        else {
            return None;
        };
        if initial.bits() == crate::MAX_INT_BITS {
            return None;
        }
        let total = match term {
            Instruction::Item => self.items.sum(),
            Instruction::Literal(n) => i128::from(n.to_i64()?) * self.items.count(),
            Instruction::Apply(..) => return None,
        };
        let change = match i64::try_from(total) {
            Ok(small) => Int::from(small),
            Err(_) => Int::from_big(total.into()).ok()?,
        };
        int_arith(*op, initial, &change).ok()
    }

    pub(super) fn run(&self, code: &Fragment, initial: Int) -> Result<Value, EvalError> {
        if let Some(sum) = self.summed(&initial) {
            return Ok(Value::Int(sum));
        }
        let mut stack = Vec::with_capacity(self.code.len() + 1);
        stack.push(initial);
        for item in self.items() {
            for instruction in &self.code {
                match instruction {
                    Instruction::Item => stack.push(Int::from(item)),
                    Instruction::Literal(n) => stack.push(n.clone()),
                    &Instruction::Apply(op, id, rhs) => {
                        let right = stack.pop().expect("right operand");
                        let left = stack.last_mut().expect("left operand");
                        *left = int_arith(op, left, &right).map_err(|kind| {
                            let mut error = super::arithmetic_error(code, kind, id, rhs);
                            // Every later iteration needs this one at the
                            // same span. The trace records that step once.
                            if item != self.last() {
                                record(&mut error, TraceStep::Value(self.read));
                            }
                            error
                        })?;
                    }
                }
            }
            debug_assert_eq!(stack.len(), 1);
        }
        Ok(Value::Int(stack.pop().expect("the accumulator")))
    }
}

#[cfg(test)]
mod tests {
    use gcsl2_diagnostics::{FileId, Span, TextRange};

    use super::*;
    use crate::eval::{Machine, Task, run};
    use crate::ir::{Exit, Iterate, ProgramBuilder};
    use crate::lazy::Lazy;
    use crate::value::Range;
    use crate::{Graph, Need};

    #[test]
    fn sums_and_counts_cover_the_full_signed_domain() {
        for (first, last, by) in [(i64::MIN, i64::MAX, 1), (i64::MAX, i64::MIN, -1)] {
            let steps = Steps { first, last, by };
            assert_eq!(steps.count(), 1_i128 << 64);
            assert_eq!(steps.count() * i128::from(i64::MIN), i128::MIN);
            assert_eq!(steps.sum(), i128::from(i64::MIN));
        }
        for first in -9..=9 {
            for by in [-7, -2, -1, 1, 2, 7] {
                for count in 1..=24 {
                    let last = first + by * (count - 1);
                    let steps = Steps { first, last, by };
                    assert_eq!(steps.count(), i128::from(count));
                    assert_eq!(
                        steps.sum(),
                        (0..count).map(|i| i128::from(first + i * by)).sum::<i128>()
                    );
                }
            }
        }
    }

    #[test]
    fn a_fold_keeps_the_chain_identity_before_and_after_it_runs() {
        for (first, end, by, reads_item) in [
            (-2, 100, 1, true),
            (-2, 100, 1, false),
            (100, -2, -4, true),
            (100, -2, -4, false),
            (i64::MAX, i64::MIN, i64::MIN, true),
            (i64::MIN, i64::MAX, i64::MAX, true),
        ] {
            let span = Span::new(FileId::from_index(0), TextRange::default());
            let mut builder = ProgramBuilder::new();
            let seed = builder.add(NodeKind::Const(Value::from(1)), span);
            let initial = builder.slot(seed);
            let bounds = Range {
                start: Some(Int::from(first)),
                end: Some(Int::from(end)),
                inclusive: true,
            };
            let range = bounds.stepped(Int::from(by)).unwrap();
            let iterable = builder.add(NodeKind::Const(range.clone()), span);
            let body = builder.begin_body(2);
            let left = builder.add(NodeKind::Load(SlotRef::local(builder.input(1))), span);
            let right = if reads_item {
                builder.add(NodeKind::Load(SlotRef::local(builder.input(0))), span)
            } else {
                builder.add(NodeKind::Const(Value::from(1)), span)
            };
            let sum = builder.add(
                NodeKind::Arith(ArithOp::Add, NumKind::Int, left, right),
                span,
            );
            let slot = builder.slot(sum);
            let control = builder.add(NodeKind::Const(Value::from(0)), span);
            builder.set_entry(body, control);
            builder.end_body();
            let root = builder.add(
                NodeKind::Loop(Box::new(LoopNode {
                    iterate: Iterate::Range,
                    iterable: Some(iterable),
                    pull: None,
                    body,
                    initial: vec![SlotRef::local(initial)],
                    control,
                    exits: vec![Exit {
                        kind: ExitKind::Next,
                        carried: vec![slot],
                        value: None,
                    }],
                    collect: false,
                    returns: false,
                    keys: None,
                })),
                span,
            );
            let graph = Graph::new(builder.finish(root));
            let program = graph.program();
            let fragment = program.entry();
            let mut previous = graph
                .root(fragment)
                .slot(program, SlotRef::local(initial))
                .clone();
            let mut ordinary = range.into_range();
            while let Some(i) = ordinary.pop() {
                let inputs = vec![Some(Lazy::done(Value::from(i))), Some(previous)];
                let (slots, _) = run(program, fragment, body, inputs, &[], &None);
                previous = slots[slot.index()].clone();
            }
            let expected = graph.identities.of(&previous, Need::Lazy);
            for before in [true, false] {
                let mut machine = Machine::new(&graph, false);
                if before {
                    // Request only the loop result object, leaving its field lazy.
                    assert!(matches!(machine.tasks.remove(0), Task::Complete));
                }
                let Value::Object(result) = machine.run().unwrap() else {
                    panic!()
                };
                let value = &result.fields()[0];
                if before {
                    assert!(matches!(&*value.lock(), crate::lazy::State::Fold { .. }));
                }
                assert_eq!(value.computed().is_none(), before);
                assert_eq!(graph.identities.of(value, Need::Lazy), expected);
            }
        }
    }
}
