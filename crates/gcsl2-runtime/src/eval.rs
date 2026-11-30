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
//! node needs their values. In this calculator every value is needed as
//! soon as it can be computed, so nothing is deferred yet; futures arrive
//! with the first construct that can produce a value nobody has asked for.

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
            }
        }
        debug_assert_eq!(self.values.len(), 1, "a program computes one value");
        Ok(self.values.pop().expect("a program computes a value"))
    }

    fn eval(&mut self, id: NodeId) {
        let program = self.program;
        let kind = &program.node(id).kind;
        if let NodeKind::Const(value) = kind {
            self.values.push(value.clone());
            return;
        }
        self.tasks.push(Task::Apply(id));
        // Pushed in reverse, so operands are evaluated in order.
        self.tasks.extend(kind.operands().rev().map(Task::Eval));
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
            NodeKind::Const(_) => unreachable!("constants are pushed directly"),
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
