//! An unobserved succession of lazy integer updates can be kept as the
//! range, the initial value and the code for one update. The loop still
//! produces a lazy field. Only forcing that field needs the initial value,
//! and only asking for its identity hashes the intermediate recipes.

use std::ops::RangeInclusive;

use super::{
    ArithOp, BodyId, EvalError, ExitKind, Fragment, FragmentId, Int, Items, NodeId, NodeKind,
    NumKind, Slot, SlotRef, Span, TraceStep, Value, int_arith, record,
};
use crate::ir::LoopNode;

pub(crate) struct Fold {
    pub(crate) fragment: FragmentId,
    pub(crate) body: BodyId,
    pub(crate) slot: Slot,
    pub(crate) items: RangeInclusive<i64>,
    pub(super) span: Span,
    pub(super) read: Span,
    code: Vec<Instruction>,
}

enum Instruction {
    Item,
    Literal(Int),
    Apply(ArithOp, NodeId, NodeId),
}

impl Fold {
    /// Accept only an unconditional update which reads the previous value
    /// first. A call, a conversion, another capture or any choice of exit
    /// needs the ordinary loop machinery.
    pub(super) fn plan(
        fragment: FragmentId,
        code: &Fragment,
        node: &LoopNode,
        items: &Items,
    ) -> Option<Self> {
        let Items::Range(range) = items else {
            return None;
        };
        if range.by().to_i64() != Some(1) {
            return None;
        }
        let (next, end) = range.ends().ok()?;
        let last = end
            .to_i64()?
            .checked_sub(i64::from(!range.bounds.inclusive))?;
        let items = next.to_i64()?..=last;
        let [exit] = node.exits.as_slice() else {
            return None;
        };
        let [slot] = exit.carried.as_slice() else {
            return None;
        };
        let body = code.body(node.body);
        if items.is_empty()
            || node.collect
            || node.returns
            || node.initial.len() != 1
            || exit.kind != ExitKind::Next
            || exit.value.is_some()
            || !matches!(&code.node(node.control).kind, NodeKind::Const(Value::Int(n)) if n.to_i64() == Some(0))
            || body.input_count() != 2
            || body.slot_count() != 3
            || body.is_step(*slot)
        {
            return None;
        }
        let root = body.initializer(*slot)?;
        let NodeKind::Arith(op, NumKind::Int, lhs, rhs) = code.node(root).kind else {
            return None;
        };
        let NodeKind::Load(previous) = code.node(lhs).kind else {
            return None;
        };
        if previous != SlotRef::local(Slot::new(1)) || op == ArithOp::Div {
            return None;
        }
        let mut operations = Vec::new();
        Self::compile(code, rhs, &mut operations)?;
        operations.push(Instruction::Apply(op, root, rhs));
        Some(Self {
            fragment,
            body: node.body,
            slot: *slot,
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

    pub(super) fn run(&self, code: &Fragment, initial: Int) -> Result<Value, EvalError> {
        let mut stack = Vec::with_capacity(self.code.len() + 1);
        stack.push(initial);
        for item in self.items.clone() {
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
                            if item != *self.items.end() {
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
    fn a_fold_keeps_the_chain_identity_before_and_after_it_runs() {
        for reads_item in [true, false] {
            let span = Span::new(FileId::from_index(0), TextRange::default());
            let mut builder = ProgramBuilder::new();
            let seed = builder.add(NodeKind::Const(Value::from(1)), span);
            let initial = builder.slot(seed);
            let iterable = builder.add(
                NodeKind::Const(Value::Range(Range {
                    start: Some(Int::from(-2)),
                    end: Some(Int::from(100)),
                    inclusive: true,
                })),
                span,
            );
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
            for i in -2..=100 {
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
                assert_eq!(value.computed().is_none(), before);
                assert_eq!(graph.identities.of(value, Need::Lazy), expected);
            }
        }
    }
}
