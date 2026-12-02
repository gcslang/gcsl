//! Ordered code, lowered to steps.
//!
//! Unordered code is lazy: it runs when its value is first needed, or
//! never. Ordered code runs where evaluation reaches it, in the order it is
//! written, and always. Both are lowered to the same lazy values; what
//! makes ordered code run where it is written is that each ordered thing is
//! a **step** of the code around it: a slot that the code computes, in the
//! order written, before it gives its value, as it computes its guards. A
//! block's steps and guards are one list, in written order, the steps of a
//! [`NodeKind::Guarded`]; in a loop's body or a callable's they are items
//! of its control plan, which runs them in order between its exits. So a
//! block runs its ordered code where the block itself runs, and an ordered
//! block runs where an ordered step of the code around it runs, up to a
//! request, a file's top level or a body a host runs. The runtime runs a
//! step whose ordered call a host answers later ahead of it: see
//! [`gcsl2_runtime::evaluate`]'s module.
//!
//! # What is a step
//!
//! - **An ordered call**, wherever it is written: its value is put in a
//!   slot, which is made a step of the code it is in, and the expression
//!   that uses it reads the slot. So in `f(read(), write("a"))` both calls
//!   run, in that order, before the statement does, whether or not `f`
//!   needs its arguments. A call is ordered if anything it runs can be (see
//!   [`Checker::call_ordered`]), and, for lowering only, so is a call of a
//!   call-only parameter whose type is ordered, and a call given one: the
//!   callers decide whether it is, and the code is lowered once for all.
//! - **An ordered statement**, `let` or field: a statement whose code has a
//!   step in it is ordered, and is itself a step, after those inside it.
//!   It is never "never used": it ran.
//! - **An `if`, `match`, `try`, block, loop, `and`, `or`, `??` or `?.`
//!   with a step inside**, which is a step of the code around it, so that
//!   it runs where it is written. Its own lazy parts, a branch, an arm, a
//!   right operand, a `try`'s body and `catch`, a loop's body, keep their
//!   steps: each is a stretch of code of its own (see
//!   [`Checker::lazily`]), whose steps run before it gives its value, and
//!   only if it runs.
//!
//! Code that is checked but never run as written, the operand of `typeof`
//! and the parts of a condition an assertion's report shows, makes no step:
//! a report shows only the parts with no ordered code in them, since
//! computing one again would run its ordered code twice.
//!
//! # How it is gathered
//!
//! Each stretch of code being checked that gives its steps to one place is
//! a [`StepScope`], kept on a stack. A step is made in the innermost.
//! Whether a stretch of code made a step is counted with the errors it can
//! throw ([`crate::failure::Errors`]), which a lambda's or a definition's
//! body keeps apart from the code it is written in.
//!
//! [`NodeKind::Guarded`]: gcsl2_runtime::ir::NodeKind::Guarded

use gcsl2_diagnostics::Span;
use gcsl2_runtime::ir::{BodyId, NodeId};

use crate::{Checker, SlotAt, Typed};

/// The steps of a stretch of code being checked.
pub(crate) struct StepScope {
    /// The body of the program the code is in.
    body: BodyId,
    /// Whether its steps are items of the control plan of the loop or
    /// callable around it, as the guards of a block in control position
    /// are, rather than gathered here.
    planned: bool,
    /// Whether its steps are let go: the code is checked, but never run as
    /// it is written.
    discard: bool,
    /// Its steps, in the order written, unless planned.
    pub(crate) slots: Vec<SlotAt>,
}

impl Checker<'_> {
    /// Starts gathering the steps of a stretch of code in the current body.
    /// If `planned`, they are items of the control plan of the loop or
    /// callable around it, if there is one.
    pub(crate) fn begin_steps(&mut self, planned: bool) {
        let body = self.builder.current_body();
        self.steps.push(StepScope {
            body,
            planned,
            discard: false,
            slots: Vec::new(),
        });
    }

    /// Stops gathering the steps begun last, and gives those not planned.
    pub(crate) fn end_steps(&mut self) -> Vec<SlotAt> {
        self.steps.pop().expect("steps are being gathered").slots
    }

    /// How many steps the code being checked has made, to compare with
    /// later: see [`stepped_since`](Self::stepped_since).
    pub(crate) fn steps_mark(&self) -> u32 {
        self.throwing.last().map_or(0, |errors| errors.steps)
    }

    /// Whether the code being checked made a step since `mark`.
    pub(crate) fn stepped_since(&self, mark: u32) -> bool {
        self.steps_mark() != mark
    }

    /// Makes the value `typed`, of code that runs something ordered, a step
    /// of the code it is in, written at `span`: gives a read of the step's
    /// slot. One that is a step already is given as it is.
    pub(crate) fn step(&mut self, typed: Typed, span: Span) -> Typed {
        let Some(node) = typed.node else {
            return typed;
        };
        if self.last_step == Some(node) || !self.can_step() {
            return typed;
        }
        let slot = self.slot(node);
        self.step_slot(slot);
        let load = self.load(slot, span);
        self.last_step = Some(load);
        Typed::new(load, typed.ty)
    }

    /// Whether a step made now would be made in the code being checked.
    fn can_step(&self) -> bool {
        self.steps
            .last()
            .is_some_and(|scope| scope.body == self.builder.current_body())
    }

    /// Makes `slot`, of the current body, a step of the code being
    /// checked.
    pub(crate) fn step_slot(&mut self, slot: SlotAt) {
        let Some(scope) = self.steps.last() else {
            return;
        };
        if scope.discard || scope.body != slot.body {
            return;
        }
        if scope.planned && self.plan_guard(true, slot) {
            return;
        }
        self.steps
            .last_mut()
            .expect("checked above")
            .slots
            .push(slot);
    }

    /// The steps made in the code being checked since it had `from`,
    /// taken from it.
    pub(crate) fn take_steps(&mut self, from: usize) -> Vec<SlotAt> {
        match self.steps.last_mut() {
            Some(scope) if scope.slots.len() > from => scope.slots.split_off(from),
            _ => Vec::new(),
        }
    }

    /// How many steps the code being checked has gathered.
    pub(crate) fn steps_gathered(&self) -> usize {
        self.steps.last().map_or(0, |scope| scope.slots.len())
    }

    /// Records that the code being checked runs something ordered if its
    /// callers give it something ordered, so must be lowered as a step: a
    /// call of a call-only parameter whose type is ordered.
    pub(crate) fn maybe_ordered(&mut self) {
        if let Some(errors) = self.throwing.last_mut() {
            errors.steps += 1;
        }
    }

    /// Checks `check`, code at `span` that runs only when its value is
    /// needed, such as a branch or the right operand of `and`, as a stretch
    /// of code of its own: its steps run before it gives its value. In
    /// `control` position in a loop or a callable, they are items of its
    /// plan.
    pub(crate) fn lazily(
        &mut self,
        control: bool,
        span: Span,
        check: impl FnOnce(&mut Self) -> Typed,
    ) -> Typed {
        self.begin_steps(control);
        let typed = check(self);
        let steps = self.end_steps();
        self.before_steps(typed, &steps, span)
    }

    /// `typed`, given once each of `steps` has run, unless it is the one
    /// step itself.
    pub(crate) fn before_steps(&mut self, typed: Typed, steps: &[SlotAt], span: Span) -> Typed {
        if steps.is_empty() || (steps.len() == 1 && typed.node == self.last_step) {
            return typed;
        }
        self.guarded(typed, steps, span)
    }

    /// Checks `check`, code that is never run as it is written, such as
    /// the operand of `typeof`, making no step. Gives whether it would have
    /// made one.
    pub(crate) fn unevaluated(&mut self, check: impl FnOnce(&mut Self) -> Typed) -> (Typed, bool) {
        let body = self.builder.current_body();
        self.steps.push(StepScope {
            body,
            planned: false,
            discard: true,
            slots: Vec::new(),
        });
        let mark = self.steps_mark();
        let typed = check(self);
        self.steps.pop();
        let stepped = self.stepped_since(mark);
        if let Some(errors) = self.throwing.last_mut() {
            errors.steps = mark;
        }
        (typed, stepped)
    }

    /// Makes `typed`, the value of an `if`, a `match`, a `try`, a block or
    /// another expression with lazy parts, at `span`, a step, if the code
    /// in it made one since `mark`: so that it runs where it is written.
    pub(crate) fn step_if_stepped(&mut self, mark: u32, typed: Typed, span: Span) -> Typed {
        if self.stepped_since(mark) {
            self.step(typed, span)
        } else {
            typed
        }
    }
}

/// The node of a step's read, if `node` is one: see [`Checker::step`].
pub(crate) fn is_step(checker: &Checker<'_>, node: Option<NodeId>) -> bool {
    node.is_some() && node == checker.last_step
}
