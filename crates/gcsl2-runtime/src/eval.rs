//! Running a program.
//!
//! The evaluator is a machine with two explicit stacks: work still to do,
//! and values computed so far. It never recurses, so the depth of a program
//! is limited by memory, not by the thread's stack, and its whole state is
//! data. That is what will let an evaluation pause on a value that is not
//! ready yet, such as a host's pending result, and resume later on any
//! thread.
//!
//! Evaluation is demand-driven: a node's operands are evaluated because the
//! node needs their values, and `and`, `or` and chains of comparisons only
//! evaluate a later operand if the result still depends on it. Nothing is
//! deferred yet: futures arrive with the first construct that can produce a
//! value nobody has asked for.

use std::cmp::Ordering;

use crate::error::{ArithError, EvalError};
use crate::float::Float;
use crate::int::Int;
use crate::ir::{ArithOp, CmpKind, CmpOp, NodeId, NodeKind, NumKind, Program};
use crate::value::Value;

/// Evaluates `program`.
///
/// # Errors
///
/// The first error raised while evaluating.
pub fn evaluate(program: &Program) -> Result<Value, EvalError> {
    Machine::new(program).run()
}

enum Task {
    /// Compute a node's value and push it.
    Eval(NodeId),
    /// Apply a node's operation to its operands' values, which are on the
    /// top of the value stack.
    Apply(NodeId),
    /// Finish an `And` or `Or` whose first operand's value is on the top of
    /// the value stack: push the result, or evaluate the second operand.
    Choose(NodeId),
    /// Make comparison `i` of a chain, between operands `i - 1` and `i`,
    /// whose values are on the top of the value stack: stop if it is false,
    /// or go on to the next.
    ChainStep(NodeId, usize),
}

struct Machine<'p> {
    program: &'p Program,
    tasks: Vec<Task>,
    values: Vec<Value>,
}

impl<'p> Machine<'p> {
    fn new(program: &'p Program) -> Self {
        Self {
            program,
            tasks: vec![Task::Eval(program.root())],
            values: Vec::new(),
        }
    }

    fn run(mut self) -> Result<Value, EvalError> {
        while let Some(task) = self.tasks.pop() {
            match task {
                Task::Eval(id) => self.eval(id),
                Task::Apply(id) => {
                    let value = self.apply(id)?;
                    self.values.push(value);
                }
                Task::Choose(id) => self.choose(id),
                Task::ChainStep(id, index) => self.chain_step(id, index),
            }
        }
        debug_assert_eq!(self.values.len(), 1, "a program computes one value");
        Ok(self.values.pop().expect("a program computes a value"))
    }

    fn eval(&mut self, id: NodeId) {
        let program = self.program;
        let kind = &program.node(id).kind;
        match kind {
            NodeKind::Const(value) => self.values.push(value.clone()),
            NodeKind::And(first, _) | NodeKind::Or(first, _) => {
                self.tasks.push(Task::Choose(id));
                self.tasks.push(Task::Eval(*first));
            }
            NodeKind::Chain(operands, _) => {
                self.tasks.push(Task::ChainStep(id, 1));
                self.tasks.push(Task::Eval(operands[1]));
                self.tasks.push(Task::Eval(operands[0]));
            }
            _ => {
                self.tasks.push(Task::Apply(id));
                // Pushed in reverse, so operands are evaluated in order.
                self.tasks.extend(kind.operands().rev().map(Task::Eval));
            }
        }
    }

    fn choose(&mut self, id: NodeId) {
        let first = boolean(self.pop());
        let (stop_on, second) = match self.program.node(id).kind {
            NodeKind::And(_, second) => (false, second),
            NodeKind::Or(_, second) => (true, second),
            _ => unreachable!("only `And` and `Or` choose"),
        };
        if first == stop_on {
            self.values.push(Value::Bool(first));
        } else {
            // The second operand's value is the result.
            self.tasks.push(Task::Eval(second));
        }
    }

    fn chain_step(&mut self, id: NodeId, index: usize) {
        let NodeKind::Chain(operands, comparisons) = &self.program.node(id).kind else {
            unreachable!("only chains step");
        };
        let right = self.pop();
        let left = self.pop();
        let (op, kind) = comparisons[index - 1];
        let holds = compare(op, kind, &left, &right);
        if !holds || index + 1 == operands.len() {
            self.values.push(Value::Bool(holds));
            return;
        }
        // The right operand is the next comparison's left: keep its value,
        // so that it is computed once.
        self.values.push(right);
        self.tasks.push(Task::ChainStep(id, index + 1));
        self.tasks.push(Task::Eval(operands[index + 1]));
    }

    fn pop(&mut self) -> Value {
        self.values.pop().expect("an operand was computed")
    }

    fn apply(&mut self, id: NodeId) -> Result<Value, EvalError> {
        let program = self.program;
        let node = program.node(id);
        let fail = |kind: ArithError, at: NodeId| EvalError {
            kind,
            span: program.node(at).span,
        };
        match node.kind {
            NodeKind::Const(_) | NodeKind::And(..) | NodeKind::Or(..) | NodeKind::Chain(..) => {
                unreachable!("evaluated without `Apply`")
            }
            NodeKind::Not(_) => Ok(Value::Bool(!boolean(self.pop()))),
            NodeKind::Neg(NumKind::Int, _) => Ok(Value::Int(int(self.pop()).neg())),
            NodeKind::Neg(NumKind::Float, _) => Ok(Value::Float(float(self.pop()).neg())),
            NodeKind::IntToFloat(_) => {
                let value = int(self.pop()).to_f64().map_err(|kind| fail(kind, id))?;
                Ok(Value::Float(
                    Float::new(value).expect("conversion gives a finite float"),
                ))
            }
            NodeKind::Arith(op, kind, _, rhs) => {
                let right = self.pop();
                let left = self.pop();
                arith(op, kind, left, right).map_err(|error| {
                    // Point at the operand at fault where there is one.
                    let at = match error {
                        ArithError::DivisionByZero | ArithError::NegativeIntExponent => rhs,
                        _ => id,
                    };
                    fail(error, at)
                })
            }
            NodeKind::Compare(op, kind, _, _) => {
                let right = self.pop();
                let left = self.pop();
                Ok(Value::Bool(compare(op, kind, &left, &right)))
            }
        }
    }
}

fn int(value: Value) -> Int {
    match value {
        Value::Int(value) => value,
        _ => unreachable!("the checker guarantees an integer"),
    }
}

fn boolean(value: Value) -> bool {
    match value {
        Value::Bool(value) => value,
        _ => unreachable!("the checker guarantees a boolean"),
    }
}

fn float(value: Value) -> Float {
    match value {
        Value::Float(value) => value,
        _ => unreachable!("the checker guarantees a float"),
    }
}

fn arith(op: ArithOp, kind: NumKind, left: Value, right: Value) -> Result<Value, ArithError> {
    if kind == NumKind::Int {
        let (a, b) = (int(left), int(right));
        if op == ArithOp::Div {
            let quotient = a.div(&b)?;
            return Ok(Value::Float(
                Float::new(quotient).expect("division gives a finite float"),
            ));
        }
        let result = match op {
            ArithOp::Add => a.add(&b),
            ArithOp::Sub => a.sub(&b),
            ArithOp::Mul => a.mul(&b),
            ArithOp::FloorDiv => a.floor_div(&b),
            ArithOp::Rem => a.rem(&b),
            ArithOp::Pow => a.pow(&b),
            ArithOp::Div => unreachable!("handled above"),
        };
        return result.map(Value::Int);
    }
    let (a, b) = (float(left), float(right));
    let result = match op {
        ArithOp::Add => a.add(b),
        ArithOp::Sub => a.sub(b),
        ArithOp::Mul => a.mul(b),
        ArithOp::Div => a.div(b),
        ArithOp::FloorDiv => a.floor_div(b),
        ArithOp::Rem => a.rem(b),
        ArithOp::Pow => a.pow(b),
    };
    result.map(Value::Float)
}

fn compare(op: CmpOp, kind: CmpKind, left: &Value, right: &Value) -> bool {
    let ordering = match (kind, left, right) {
        (CmpKind::Int, Value::Int(a), Value::Int(b)) => a.cmp(b),
        (CmpKind::Float, Value::Float(a), Value::Float(b)) => {
            a.get().partial_cmp(&b.get()).expect("floats are finite")
        }
        (CmpKind::IntFloat, Value::Int(a), Value::Float(b)) => a.cmp_f64(b.get()),
        (CmpKind::FloatInt, Value::Float(a), Value::Int(b)) => b.cmp_f64(a.get()).reverse(),
        (CmpKind::Bool, Value::Bool(a), Value::Bool(b)) => {
            debug_assert!(
                matches!(op, CmpOp::Eq | CmpOp::Ne),
                "booleans are not ordered"
            );
            a.cmp(b)
        }
        _ => unreachable!("the checker guarantees the operands' kinds"),
    };
    match op {
        CmpOp::Eq => ordering == Ordering::Equal,
        CmpOp::Ne => ordering != Ordering::Equal,
        CmpOp::Lt => ordering == Ordering::Less,
        CmpOp::Le => ordering != Ordering::Greater,
        CmpOp::Gt => ordering == Ordering::Greater,
        CmpOp::Ge => ordering != Ordering::Less,
    }
}
