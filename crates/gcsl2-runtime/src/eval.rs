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
//! evaluate a later operand if the result still depends on it. Bindings
//! and fields are lazier still: each is a [`Lazy`], computed the first time
//! something needs it and never again, so a value nobody needs is never
//! computed at all.

use std::cmp::Ordering;
use std::sync::Arc;

use crate::error::{ArithError, EvalError};
use crate::float::Float;
use crate::int::Int;
use crate::ir::{
    ArithOp, BodyId, CmpKind, CmpOp, FieldSource, NodeId, NodeKind, NumKind, Program, TypeTest,
};
use crate::lazy::{Frame, Lazy, State};
use crate::value::{Object, Value};

/// Evaluates `program`, and computes its value in full: every field of an
/// object it gives, however deeply nested, is computed before it returns.
///
/// # Errors
///
/// The first error raised while evaluating.
pub fn evaluate(program: &Program) -> Result<Value, EvalError> {
    Machine::new(program).run()
}

enum Task {
    /// Compute the value on the top of the value stack in full, leaving it
    /// there.
    Complete,
    /// Compute every field of a value, if it is an object.
    CompleteValue(Value),
    /// Compute a lazy value in full.
    CompleteLazy(Lazy),
    /// Compute in full the value on the top of the value stack, taking it
    /// off.
    CompletePopped,
    /// Record the value on the top of the value stack as a lazy value's.
    Fill(Lazy),
    /// Return to the frame before the current one.
    LeaveFrame,
    /// Take the object on the top of the value stack and push the value of
    /// its field at an index.
    GetField(u32),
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
    /// The frames of the code being run, the current one last.
    frames: Vec<Arc<Frame>>,
    /// Every frame made so far. Frames live as long as the evaluation,
    /// which keeps their pending values usable.
    #[allow(dead_code, reason = "it is never read: it only keeps frames alive")]
    arena: Vec<Arc<Frame>>,
}

impl<'p> Machine<'p> {
    fn new(program: &'p Program) -> Self {
        let root = program.body(BodyId::ROOT);
        let frame = Frame::new(BodyId::ROOT, None, Vec::new(), root.slot_count());
        Self {
            program,
            tasks: vec![Task::Complete, Task::Eval(program.root())],
            values: Vec::new(),
            frames: vec![frame.clone()],
            arena: vec![frame],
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
                Task::GetField(index) => {
                    let Value::Object(object) = self.pop() else {
                        unreachable!("the checker guarantees an object");
                    };
                    self.force(&object.fields()[index as usize]);
                }
                Task::Fill(lazy) => {
                    let value = self.values.last().expect("a value was computed");
                    lazy.fill(value.clone());
                }
                Task::LeaveFrame => {
                    self.frames.pop();
                }
                Task::Complete => {
                    let value = self.values.last().expect("a value was computed");
                    self.tasks.push(Task::CompleteValue(value.clone()));
                }
                Task::CompleteValue(value) => {
                    if let Value::Object(object) = value {
                        self.tasks.extend(
                            object
                                .fields()
                                .iter()
                                .rev()
                                .cloned()
                                .map(Task::CompleteLazy),
                        );
                    }
                }
                Task::CompleteLazy(lazy) => {
                    self.tasks.push(Task::CompletePopped);
                    self.force(&lazy);
                }
                Task::CompletePopped => {
                    let value = self.pop();
                    self.tasks.push(Task::CompleteValue(value));
                }
            }
        }
        debug_assert_eq!(self.values.len(), 1, "a program computes one value");
        Ok(self.values.pop().expect("a program computes a value"))
    }

    fn frame(&self) -> &Arc<Frame> {
        self.frames.last().expect("code runs in a frame")
    }

    /// Pushes a lazy value, after computing it if it has not been.
    fn force(&mut self, lazy: &Lazy) {
        let mut state = lazy.lock();
        match &*state {
            State::Done(value) => {
                let value = value.clone();
                drop(state);
                self.values.push(value);
            }
            State::Pending { frame, slot } => {
                let frame = frame
                    .upgrade()
                    .expect("a pending value's frame lives as long as its evaluation");
                let initializer = self
                    .program
                    .body(frame.body())
                    .initializer(*slot)
                    .expect("an input is given its value, so it is never pending");
                *state = State::Running;
                drop(state);
                self.tasks.push(Task::Fill(lazy.clone()));
                self.tasks.push(Task::LeaveFrame);
                self.tasks.push(Task::Eval(initializer));
                self.frames.push(frame);
            }
            State::Running => {
                unreachable!("a value never depends on itself: bindings refer only to earlier ones")
            }
        }
    }

    fn eval(&mut self, id: NodeId) {
        let program = self.program;
        let kind = &program.node(id).kind;
        match kind {
            NodeKind::Const(value) => self.values.push(value.clone()),
            NodeKind::Load(slot) => {
                let lazy = self.frame().slot(*slot).clone();
                self.force(&lazy);
            }
            NodeKind::Field(object, index) => {
                self.tasks.push(Task::GetField(*index));
                self.tasks.push(Task::Eval(*object));
            }
            NodeKind::And(first, _)
            | NodeKind::Or(first, _)
            | NodeKind::If {
                condition: first, ..
            } => {
                self.tasks.push(Task::Choose(id));
                self.tasks.push(Task::Eval(*first));
            }
            NodeKind::Unreachable => unreachable!("the checker guarantees nothing needs this"),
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
            NodeKind::If { branches, .. } => {
                let branch = if first { branches[0] } else { branches[1] };
                self.tasks.push(Task::Eval(branch));
                return;
            }
            _ => unreachable!("only `And`, `Or` and `If` choose"),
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
        match &node.kind {
            NodeKind::Const(_)
            | NodeKind::And(..)
            | NodeKind::Or(..)
            | NodeKind::If { .. }
            | NodeKind::Unreachable
            | NodeKind::Chain(..)
            | NodeKind::Load(_)
            | NodeKind::Field(..) => {
                unreachable!("evaluated without `Apply`")
            }
            NodeKind::Is(tests, _) => {
                let value = self.pop();
                Ok(Value::Bool(tests.iter().any(|test| passes(test, &value))))
            }
            NodeKind::Object(object) => {
                let spread_values = self
                    .values
                    .split_off(self.values.len() - object.spreads.len());
                let spreads: Vec<Object> = spread_values
                    .into_iter()
                    .map(|value| match value {
                        Value::Object(object) => object,
                        _ => unreachable!("the checker guarantees that spreads are objects"),
                    })
                    .collect();
                let frame = self.frame();
                let fields = object
                    .fields
                    .iter()
                    .map(|source| match *source {
                        FieldSource::Slot(slot) => frame.slot(slot).clone(),
                        FieldSource::Spread { spread, field } => {
                            spreads[spread as usize].fields()[field as usize].clone()
                        }
                    })
                    .collect();
                Ok(Value::Object(Object::new(object.shape.clone(), fields)))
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
            &NodeKind::Arith(op, kind, _, rhs) => {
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
            &NodeKind::Compare(op, kind, _, _) => {
                let right = self.pop();
                let left = self.pop();
                Ok(Value::Bool(compare(op, kind, &left, &right)))
            }
            NodeKind::Interpolate { texts, values } => {
                let parts = self.values.split_off(self.values.len() - values.len());
                let mut text = texts[0].to_string();
                for (value, after) in parts.iter().zip(&texts[1..]) {
                    text.push_str(
                        &value
                            .to_text()
                            .expect("the checker guarantees a value with text"),
                    );
                    text.push_str(after);
                }
                Ok(Value::String(text.into()))
            }
            NodeKind::Join(..) => {
                let right = string(self.pop());
                let left = string(self.pop());
                Ok(Value::String(format!("{left}{right}").into()))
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

fn string(value: Value) -> Arc<str> {
    match value {
        Value::String(text) => text,
        _ => unreachable!("the checker guarantees a string"),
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

/// Whether `value` passes `test`.
fn passes(test: &TypeTest, value: &Value) -> bool {
    match (test, value) {
        (TypeTest::Int, Value::Int(_))
        | (TypeTest::Float, Value::Float(_))
        | (TypeTest::Bool, Value::Bool(_))
        | (TypeTest::String, Value::String(_))
        | (TypeTest::None, Value::None)
        | (TypeTest::Object, Value::Object(_)) => true,
        (TypeTest::Literal(literal), value) => equal(literal, value),
        _ => false,
    }
}

/// Whether two values are equal. An integer equals a float of the same
/// value; values of different kinds are never equal.
fn equal(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Int(a), Value::Int(b)) => a == b,
        (Value::Float(a), Value::Float(b)) => a.get() == b.get(),
        (Value::Int(a), Value::Float(b)) | (Value::Float(b), Value::Int(a)) => {
            a.cmp_f64(b.get()) == Ordering::Equal
        }
        (Value::Bool(a), Value::Bool(b)) => a == b,
        (Value::String(a), Value::String(b)) => a == b,
        (Value::None, Value::None) => true,
        _ => false,
    }
}

fn compare(op: CmpOp, kind: CmpKind, left: &Value, right: &Value) -> bool {
    if kind == CmpKind::Deep {
        let equal = equal(left, right);
        return match op {
            CmpOp::Eq => equal,
            CmpOp::Ne => !equal,
            _ => unreachable!("values of any kind are compared for equality only"),
        };
    }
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
        // UTF-8 orders strings as their code points do.
        (CmpKind::String, Value::String(a), Value::String(b)) => a.cmp(b),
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
