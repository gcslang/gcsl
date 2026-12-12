//! Checking `match` and loops.
//!
//! # Loops
//!
//! A loop's body is a body of the program of its own, run once for each
//! iteration in a run of its own, with slots of its own. A loop carries the bindings from
//! outside it that it assigns to: each iteration is given their values
//! from the iteration before as inputs, and the loop gives their values
//! after its last. A carried binding that the loop does not in fact change
//! keeps its value from before it.
//!
//! An iteration can end in several ways: at the end of the body, at a
//! `break` or `continue`, or where a filter or a `while` condition stops
//! it. Each is an exit, which records the carried bindings' values there.
//! The control plan records, in order, the exits and the conditions of
//! the `if`s and `match`es that lead to them; from it the checker builds
//! the node that decides which exit an iteration takes, which computes
//! only those conditions. So a loop stays as lazy as the rest of the
//! language: running it computes only what decides how far it goes.
//!
//! A carried binding's type at the start of an iteration is the union of
//! its types at the end of every iteration, which depend on the body, so
//! the body can be checked more than once: see [`Checker::run_loop`].

use std::sync::Arc;

use gcsl2_diagnostics::{Diagnostic, Span};
use gcsl2_runtime::ir::{
    ArmTest, BodyId, Exit, ExitKind, Iterate, LoopNode, NodeId, NodeKind, Slot, SlotRef,
};
use gcsl2_runtime::{Int, Value};
use gcsl2_syntax::ast::{BlockExpr, Expr, ForExpr, MatchArm, MatchExpr, Pattern, WhileExpr};
use gcsl2_syntax::green::GreenRef;
use gcsl2_syntax::{SyntaxKind, SyntaxNode};

use crate::block::{Assigned, BindingId, Version, join_assigned};
use crate::expr::quoted;
use crate::flow::{Branch, Fact};
use crate::test::Test;
use crate::ty::Literal;
use crate::{Checker, SlotAt, Ty, Typed};

impl Checker<'_> {
    /// `match x { T => … }`. Each arm takes the values of its type that no
    /// arm above it took, and the matched value, if it is a name, is
    /// narrowed to them inside the arm. Every value must be taken by some
    /// arm.
    ///
    /// An arm that can never run is warned about, unless the only reason
    /// is a literal type that was inferred: with `let n = 5`, `match n { 1
    /// | 2 => …; else => … }` is how the code reads whatever `n` is later
    /// made, and an inferred type never constrains. So the arms are also
    /// followed with the matched value's type widened, and an arm that
    /// takes some of those values is not warned about, unless the value is
    /// a name whose type was written. An `else` takes every value either
    /// way.
    pub(crate) fn match_expr(&mut self, expr: &MatchExpr, control: bool) -> Typed {
        let span = self.span(expr.syntax());
        let scrutinee_expr = expr.scrutinee();
        let scrutinee = scrutinee_expr
            .as_ref()
            .map_or(Typed::ERROR, |scrutinee| self.expr(scrutinee));
        let name = match &scrutinee_expr {
            Some(Expr::Name(name)) => self.read_of(name),
            _ => None,
        };
        let slot = scrutinee.node.map(|node| self.slot(node));
        let scrutinee_span = scrutinee_expr
            .as_ref()
            .map_or(span, |scrutinee| self.span(scrutinee.syntax()));
        let subject = Subject {
            slot,
            ty: scrutinee.ty,
            name,
            span: scrutinee_span,
            what: "match",
        };
        self.match_on(&subject, &expr.arms().collect::<Vec<_>>(), control, span)
    }

    /// The arms of a `match`, or of a `catch`, at `span`, on `subject`.
    pub(crate) fn match_on(
        &mut self,
        subject: &Subject,
        arms: &[MatchArm],
        control: bool,
        span: Span,
    ) -> Typed {
        let scrutinee = Typed {
            node: None,
            ty: subject.ty.clone(),
        };
        let name = subject.name.clone();
        let slot = subject.slot;
        let written = name
            .as_ref()
            .is_some_and(|read| self.scopes.bindings[read.binding.0].written.is_some());

        let mut remaining = scrutinee.ty.clone();
        let mut remaining_widened = scrutinee.ty.widen();
        let mut tests: Vec<ArmTest> = Vec::new();
        let mut guards: Vec<NodeId> = Vec::new();
        let mut branches: Vec<Branch<Typed>> = Vec::new();
        let mut ok = true;
        let mut has_else = false;
        let mut statement_guards = crate::StatementGuards::default();
        let mut plans = Vec::new();
        for arm in arms {
            let is_else = arm.else_token().is_some();
            let pattern = if is_else {
                has_else = true;
                Some(remaining.clone())
            } else {
                let outer = self.implicit_scope.replace(scrutinee.ty.clone());
                let pattern = arm
                    .pattern()
                    .and_then(|pattern| self.type_expr(&pattern, true));
                self.implicit_scope = outer;
                pattern
            };
            let pattern = pattern.filter(|pattern| {
                is_else
                    || arm.pattern().is_none_or(|written| {
                        let span = self.span(written.syntax());
                        !self.report_indistinct(&scrutinee.ty, pattern, span)
                    })
            });
            let Some(pattern) = pattern else {
                ok = false;
                // Check the arm's value anyway, for its own errors.
                self.plan_open(control);
                let branch = self.branch(&[], |this| arm_value(this, arm, control));
                plans.push(self.plan_close(control));
                branches.push(branch);
                tests.push(ArmTest::Any);
                continue;
            };
            let test = match (is_else, slot) {
                (true, _) | (_, None) => ArmTest::Any,
                (false, Some(slot)) => {
                    let span = arm
                        .pattern()
                        .map_or_else(|| self.span(arm.syntax()), |p| self.span(p.syntax()));
                    match self.type_test(slot, &pattern, span) {
                        Test::Any => ArmTest::Any,
                        Test::Kind(tests) => ArmTest::Kind(tests),
                        Test::Node(node) => {
                            let index =
                                u32::try_from(guards.len()).expect("fewer than 2 ** 32 arms");
                            guards.push(node);
                            ArmTest::Guard(index)
                        }
                    }
                }
            };
            let mut matched = remaining.intersect(&pattern);
            let matched_widened = if is_else {
                std::mem::replace(&mut remaining_widened, Ty::Never)
            } else {
                remaining_widened.intersect(&pattern)
            };
            let only_inferred = !written && matched_widened != Ty::Never;
            if matched == Ty::Never && only_inferred {
                // The arm is checked with what the value could be if its
                // type were widened, which is all it means to handle.
                matched = matched_widened;
            } else if matched == Ty::Never && remaining != Ty::Error {
                let pattern_span = arm
                    .pattern()
                    .map_or_else(|| self.span(arm.syntax()), |p| self.span(p.syntax()));
                let label = if remaining == Ty::Never {
                    "the arms above take every value".to_owned()
                } else if scrutinee.ty.intersect(&pattern) == Ty::Never {
                    format!("the value is never `{pattern}`")
                } else {
                    format!("the arms above take every `{pattern}`")
                };
                let can_happen = |error: &Ty| {
                    error.fits(&scrutinee.ty)
                        || scrutinee
                            .ty
                            .test_members()
                            .iter()
                            .any(|caught| caught.fits(error))
                };
                let diagnostic = if subject.what == "catch"
                    && !pattern.test_members().iter().any(can_happen)
                {
                    Diagnostic::warning("this error cannot happen here", pattern_span)
                        .with_primary_label(format!("nothing in the `try` can throw `{pattern}`"))
                } else {
                    Diagnostic::warning("this arm never runs", pattern_span)
                        .with_primary_label(label)
                };
                self.report(diagnostic);
            }
            let facts: Vec<_> = name
                .iter()
                .map(|read| Fact::about(read, matched.clone()))
                .collect();
            self.plan_open(control);
            let branch = self.branch(&facts, |this| arm_value(this, arm, control));
            statement_guards.merge(self.branch_statement_guards(&branch));
            plans.push(self.plan_close(control));
            branches.push(branch);
            tests.push(test);
            remaining = remaining.subtract(&pattern);
            remaining_widened = remaining_widened.subtract(&pattern);
        }
        // What is left, however wrong an arm is, as one being written is.
        self.note_cases(span, &remaining, has_else);

        if ok && !has_else && remaining != Ty::Never && remaining != Ty::Error {
            let scrutinee_span = subject.span;
            let mut diagnostic = if subject.what == "catch" {
                Diagnostic::error("this `catch` does not handle every error", scrutinee_span)
                    .with_primary_label(format!("this can also be `{remaining}`"))
                    .with_help("add an arm for what is missing, or an `else` arm, as in `else => throw err`")
            } else {
                Diagnostic::error("this `match` does not handle every value", scrutinee_span)
                    .with_primary_label(format!("this can also be `{remaining}`"))
                    .with_help("add an arm for what is missing, or an `else` arm")
            };
            let open = remaining.test_members().iter().any(|member| {
                matches!(member, Ty::Named(named) if matches!(named.def.kind, crate::ty::DefKind::Enum { .. }))
            });
            if open {
                diagnostic = diagnostic.with_note(
                    "an enum is open: code anywhere it can be seen can add a member, so a `match` over one needs an `else` arm",
                );
            }
            self.report(self.blame(diagnostic, &[scrutinee_span]));
            ok = false;
        }

        self.plan_branch(
            control,
            slot.map(|slot| Selector::Match(slot, tests.clone(), guards.clone())),
            plans,
        );
        let diverges: Vec<bool> = branches.iter().map(|branch| branch.diverges).collect();
        let ends: Vec<&[_]> = branches.iter().map(|branch| &branch.ends[..]).collect();
        let merge_tests = tests.clone();
        let merge_guards = guards.clone();
        self.merge(&ends, &diverges, span, |this, loads| {
            let scrutinee = this.load(slot?, span);
            let arms = loads
                .into_iter()
                .map(|load| load.unwrap_or_else(|| this.add(NodeKind::Unreachable, span)))
                .collect();
            Some(NodeKind::Match {
                scrutinee,
                tests: merge_tests.clone(),
                arms,
                guards: merge_guards.clone(),
            })
        });
        if !diverges.is_empty() && diverges.iter().all(|diverges| *diverges) {
            self.flow.diverging = true;
        }

        let ty = Ty::union(
            branches
                .iter()
                .filter(|branch| !branch.diverges)
                .map(|branch| branch.value.ty.clone()),
        );
        self.statement_guards = statement_guards;
        self.report_implicit_conflicts(&ty, span);
        let arms: Option<Vec<_>> = branches.iter().map(|branch| branch.value.node).collect();
        let (true, Some(slot), Some(mut arms)) = (ok, slot, arms) else {
            return Typed { node: None, ty };
        };
        let mut tests = tests;
        // A `catch` without `else` passes on any error its arms do not
        // take, as `else => throw err` would. The checker makes them cover
        // every error it knows the `try` can throw, but a value that needs
        // itself can fail anywhere.
        if subject.what == "catch" && !has_else {
            let error = self.load(slot, span);
            arms.push(self.add(NodeKind::Throw(error, None), span));
            tests.push(ArmTest::Any);
        }
        let scrutinee = self.load(slot, span);
        let node = self.add(
            NodeKind::Match {
                scrutinee,
                tests,
                arms,
                guards,
            },
            span,
        );
        self.branch_sources.record(
            node,
            &ty,
            branches.into_iter().map(|branch| {
                if branch.diverges {
                    Ty::Never
                } else {
                    branch.value.ty
                }
            }),
        );
        Typed::new(node, ty)
    }
}

/// What a `match`, or a `catch`, takes apart.
pub(crate) struct Subject {
    /// The slot holding the value, unless it is wrong.
    pub(crate) slot: Option<SlotAt>,
    /// Its type.
    pub(crate) ty: Ty,
    /// The binding it is a read of, which each arm narrows, if it is one.
    pub(crate) name: Option<crate::flow::Read>,
    /// Where it is written.
    pub(crate) span: Span,
    /// What takes it apart: `match` or `catch`.
    pub(crate) what: &'static str,
}

/// Checks an arm's value, if it has one. An assignment in its place has
/// been reported, but is checked, so that the binding counts as changed.
fn arm_value(checker: &mut Checker, arm: &MatchArm, control: bool) -> Typed {
    // Its steps run only if it is chosen.
    checker.statement_guards = Default::default();
    let span = checker.span(arm.syntax());
    checker.lazily(control, span, |checker| {
        if let Some(assignment) = arm.assignment() {
            checker.assignment(&assignment);
            return Typed::ERROR;
        }
        arm.body().map_or(Typed::ERROR, |body| {
            checker.flow.control = control;
            checker.expr(&body)
        })
    })
}

/// A loop being checked, or the body of a callable, whose `return`s end
/// it as `break` ends an iteration.
pub(crate) struct LoopContext {
    /// Whether it is a callable's body rather than a loop's.
    pub(crate) callable: bool,
    /// The bindings it carries, with the input slots that hold their
    /// values at the start of each iteration.
    pub(crate) carried: Vec<(BindingId, SlotAt)>,
    /// The ways its iterations can end.
    pub(crate) exits: Vec<ExitPlan>,
    /// The control plan: the sequences being recorded, innermost last.
    pub(crate) plan: Vec<Vec<PlanItem>>,
    /// For a callable's body, its result's type, if it is written.
    pub(crate) result: Option<Ty>,
    /// For a callable's body that wraps an argument given to a `Thunk`
    /// parameter, the parameter's name, if it has one: a `return` in it
    /// is an error, since it would leave the thunk.
    pub(crate) thunk: Option<Option<Arc<str>>>,
}

impl LoopContext {
    /// The context of a callable's body, which gives the values of the
    /// `carried` bindings, held in their input slots at its start, with its
    /// result at each exit.
    pub(crate) fn callable(carried: Vec<(BindingId, SlotAt)>) -> Self {
        Self {
            callable: true,
            carried,
            exits: Vec::new(),
            plan: vec![Vec::new()],
            result: None,
            thunk: None,
        }
    }
}

/// One way an iteration can end, as the checker records it.
pub(crate) struct ExitPlan {
    kind: ExitKind,
    /// The carried bindings' versions there.
    pub(crate) carried: Vec<Version>,
    /// The value collected there, if any; inner `None` if it is wrong.
    pub(crate) value: Option<Option<SlotAt>>,
    /// The type of that value.
    pub(crate) ty: Ty,
    /// Where the value is given.
    pub(crate) span: Span,
}

/// A step of a loop's control plan: how an iteration decides which way it
/// ends. The steps of a sequence are taken in order until one ends the
/// iteration.
pub(crate) enum PlanItem {
    /// End the iteration by exit `usize`.
    Exit(usize),
    /// Compute the guard in a slot, then go on.
    Guard(SlotAt),
    /// Register a cleanup when this point in the plan is reached.
    Defer(SlotAt),
    /// Close this block before continuing in the outer plan.
    EndDefers(usize),
    /// A subsequent statement starts here. Even one with no steps
    /// prevents the preceding block from being the return expression.
    Boundary,
    /// Choose one of the sequences, then go on with what follows.
    Branch(Selector, Vec<Vec<PlanItem>>),
}

impl PlanItem {
    /// A callable's implicit return still needs its final expression.
    /// On every path that reaches it, keep the innermost cleanups around
    /// that expression, just as for an explicit return. Stop at the first
    /// intervening statement. Loop items deliberately remain lazy.
    pub(crate) fn returning(plan: &mut Vec<Self>) {
        while matches!(plan.last(), Some(Self::EndDefers(_))) {
            plan.pop();
        }
        if let Some(Self::Branch(_, arms)) = plan.last_mut() {
            for arm in arms {
                Self::returning(arm);
            }
        }
    }

    fn has_guard(&self) -> bool {
        match self {
            Self::Guard(_) | Self::Defer(_) => true,
            Self::Branch(_, branches) => branches.iter().flatten().any(Self::has_guard),
            Self::Exit(_) | Self::EndDefers(_) | Self::Boundary => false,
        }
    }
}

/// What chooses among a branch's sequences.
pub(crate) enum Selector {
    /// A condition in a slot: the first sequence if it is `true`.
    If(SlotAt),
    /// A value in a slot, matched against each sequence's test, with the
    /// guards the tests refer to.
    Match(SlotAt, Vec<ArmTest>, Vec<NodeId>),
}

/// How many times a loop's body is checked, at most, to find the types of
/// the bindings it carries: see [`Checker::run_loop`].
const MAX_ROUNDS: usize = 16;

/// What a carried binding is at the start of each iteration of a loop.
struct Entry {
    ty: Ty,
    /// The assignments that may have given it its value.
    assigned: Arc<[Assigned]>,
}

/// One check of a loop's body.
struct Round {
    body: BodyId,
    context: LoopContext,
    control: Option<NodeId>,
    value: Typed,
    collect: bool,
    guarded: bool,
}

/// Undo records needed by the open trials. An inner trial that commits
/// may still be rolled back by an enclosing trial.
#[derive(Default)]
pub(crate) struct Trials {
    depth: usize,
    pub(crate) units: Vec<crate::module::Logged>,
    pub(crate) defs: Vec<crate::function::DefLogged>,
    pub(crate) claims: Vec<(crate::function::DefCall, Ty)>,
    pub(crate) statics: Vec<BindingId>,
}

impl Trials {
    pub(crate) fn active(&self) -> bool {
        self.depth != 0
    }

    fn end(&mut self) {
        self.depth -= 1;
        if !self.active() {
            self.units.clear();
            self.defs.clear();
            self.claims.clear();
            self.statics.clear();
        }
    }
}

/// What [`Checker::checkpoint`] records.
#[must_use = "keep or restore this trial before ending its enclosing trial"]
pub(crate) struct Checkpoint {
    builder: gcsl2_runtime::ir::Checkpoint,
    explained: usize,
    diagnostics: usize,
    bindings: usize,
    warned: crate::block::Warnings,
    defs: crate::function::DefsCheckpoint,
    statics: usize,
    bodies: usize,
    clashes: usize,
    too_deep: bool,
    /// How many units had been begun.
    units: usize,
    /// Field links read from answers before this trial.
    pending_fields: usize,
    branch_sources: usize,
    /// How many steps the code being checked had gathered.
    steps: usize,
}

/// What a loop is, beyond its body.
/// How a `for` pulls its items: see [`Checker::pulled_loop`].
struct Pulled {
    iterate: Iterate,
    /// What it iterates: the iterator `iterate()` gives, or the stream.
    iterable: NodeId,
    /// The function each item is pulled with.
    pull: NodeId,
    /// The type of each item.
    item: Ty,
}

enum LoopSpec {
    /// `for patterns in iterable if filter`.
    For {
        iterate: Option<Iterate>,
        iterable: Option<NodeId>,
        /// The function that pulls each item, if they are pulled.
        pull: Option<NodeId>,
        patterns: Vec<Pattern>,
        items: Vec<Ty>,
        filter: Option<Expr>,
        /// For a loop over an object, the keys it takes.
        keys: Option<Arc<gcsl2_runtime::KeyFilter>>,
    },
    /// `while condition`.
    While { condition: Option<Expr> },
}

impl Checker<'_> {
    /// How many exits the innermost loop has recorded.
    pub(crate) fn exit_count(&self) -> usize {
        self.flow
            .loops
            .last()
            .map_or(0, |context| context.exits.len())
    }

    /// Starts recording a branch's control plan, if the branch is in
    /// `control` position in a loop.
    pub(crate) fn plan_open(&mut self, control: bool) {
        if let (true, Some(context)) = (control, self.flow.loops.last_mut()) {
            context.plan.push(Vec::new());
        }
    }

    /// Finishes recording a branch's control plan, which `plan_open`
    /// started with the same `control`.
    pub(crate) fn plan_close(&mut self, control: bool) -> Vec<PlanItem> {
        match (control, self.flow.loops.last_mut()) {
            (true, Some(context)) => context.plan.pop().expect("a sequence was opened"),
            _ => Vec::new(),
        }
    }

    /// Adds to the control plan, if the code is in `control` position in a
    /// loop, a choice among `arms` made by `selector`, unless none of them
    /// can end the iteration.
    pub(crate) fn plan_branch(
        &mut self,
        control: bool,
        selector: Option<Selector>,
        arms: Vec<Vec<PlanItem>>,
    ) {
        let (true, Some(selector), Some(context)) = (control, selector, self.flow.loops.last_mut())
        else {
            return;
        };
        if arms.iter().any(|arm| !arm.is_empty()) {
            context
                .plan
                .last_mut()
                .expect("a sequence is open")
                .push(PlanItem::Branch(selector, arms));
        }
    }

    /// Adds a guard, whose value is in `slot`, to the control plan, if the
    /// code is in `control` position in a loop or a callable's body.
    /// Returns whether it did.
    pub(crate) fn plan_guard(&mut self, control: bool, slot: SlotAt) -> bool {
        let (true, Some(context)) = (control, self.flow.loops.last_mut()) else {
            return false;
        };
        context
            .plan
            .last_mut()
            .expect("a sequence is open")
            .push(PlanItem::Guard(slot));
        true
    }

    /// The versions the innermost loop's carried bindings have now. Their
    /// values are used, by the next iteration or after the loop.
    fn snapshot(&mut self) -> Vec<Version> {
        let context = self.flow.loops.last().expect("a loop is being checked");
        context
            .carried
            .iter()
            .map(|(id, _)| {
                let current = &mut self.scopes.bindings[id.0].current;
                current.read = true;
                current.clone()
            })
            .collect()
    }

    /// Records an exit of the innermost loop, with the carried bindings'
    /// current values and the value it gives, of type `ty`, at `span`, and
    /// adds it to the plan.
    pub(crate) fn exit(
        &mut self,
        kind: ExitKind,
        value: Option<Option<SlotAt>>,
        ty: Ty,
        span: Span,
    ) {
        // A loop passes an explicit return out through an otherwise lazy
        // slot. Evaluate its outer value before leaving the iteration,
        // so a failure belongs to the body and precedes cleanup. A
        // collected item (Next) is still lazy.
        if kind == ExitKind::Return
            && let Some(Some(slot)) = value
        {
            self.plan_guard(true, slot);
        }
        let carried = self.snapshot();
        let context = self.flow.loops.last_mut().expect("a loop is being checked");
        let index = context.exits.len();
        context.exits.push(ExitPlan {
            kind,
            carried,
            value,
            ty,
            span,
        });
        context
            .plan
            .last_mut()
            .expect("a sequence is open")
            .push(PlanItem::Exit(index));
    }

    /// `break` or `continue`, which `kind` says. Either must be a statement
    /// in a loop, in `control` position.
    pub(crate) fn leave(&mut self, node: &SyntaxNode, kind: ExitKind, control: bool) -> Typed {
        let word = if kind == ExitKind::Stop {
            "break"
        } else {
            "continue"
        };
        let span = self.span(node);
        if self.flow.loops.is_empty() && self.callables.last().is_some_and(|c| c.parallel.is_some())
        {
            self.report(Diagnostic::error(
                format!("`{word}` cannot leave a `parallel` branch"),
                span,
            ));
            return Typed::ERROR;
        }
        if self.flow.loops.is_empty() && self.trying {
            self.report(Diagnostic::error(
                format!("`{word}` cannot leave a `try` or a `catch`"),
                span,
            ));
            return Typed::ERROR;
        }
        if self
            .flow
            .loops
            .last()
            .is_none_or(|context| context.callable)
        {
            self.report(Diagnostic::error(
                format!("`{word}` can only be used in a loop"),
                span,
            ));
            return Typed::ERROR;
        }
        if !control {
            self.report(
                Diagnostic::error(format!("`{word}` can only be used as a statement"), span)
                    .with_note(format!(
                        "`{word}` can stand on its own in a loop's body, or in a branch of an `if` or a `match` that does"
                    )),
            );
            return Typed::ERROR;
        }
        self.exit(kind, None, Ty::Never, span);
        self.flow.diverging = true;
        Typed::new(self.add(NodeKind::Unreachable, span), Ty::Never)
    }

    /// `for x in xs if c { … }`.
    pub(crate) fn for_expr(&mut self, expr: &ForExpr, statement: bool) -> Typed {
        let span = self.span(expr.syntax());
        let patterns = expr.patterns();
        let iterable_expr = expr.iterable();
        let iterable = iterable_expr
            .as_ref()
            .map_or(Typed::ERROR, |iterable| self.expr(iterable));
        let two = patterns.len() == 2;
        let iterable_span = iterable_expr
            .as_ref()
            .map_or(span, |iterable| self.span(iterable.syntax()));
        let object = iterable.ty.as_object();
        // A list's items keep their types: `for m in ["debug", "release"]`
        // gives `"debug" | "release"`.
        let iterated = match (iterable.ty.as_list(), &object) {
            (Some(element), _) => Ty::List(Arc::new(element)),
            (None, Some(object)) => Ty::Object(object.clone()),
            (None, None) => iterable.ty.operational().widen(),
        };
        let mut object_keys = None;
        // A type of its own with its own `Iterable`, and a type the
        // language's own loops do not take but `Iterable` or `Stream` does,
        // is pulled from, an item at a time.
        let pulled = self.pulled_loop(&iterable, &iterated, iterable_span, two, span);
        let mut pull = None;
        let mut iterable_node = iterable.node;
        let (iterate, items) = match iterated {
            _ if let Some(pulled) = pulled => {
                pull = Some(pulled.pull);
                iterable_node = Some(pulled.iterable);
                let items = match (pulled.iterate, two) {
                    (Iterate::Pull { .. }, true) => vec![Ty::Int, pulled.item],
                    _ => vec![pulled.item],
                };
                (Some(pulled.iterate), items)
            }
            Ty::Object(_) if let Some(object) = object => {
                // Each field the type lists, then the others its types for
                // other fields take: only those are iterated.
                let keys = Ty::union(
                    object
                        .fields()
                        .iter()
                        .map(|(name, _)| Ty::Literal(Literal::String(name.clone())))
                        .chain(object.keyed_fields().iter().map(|(key, _)| key.clone()))
                        .chain(object.rests().iter().map(|(key, _)| key.clone())),
                );
                let values = Ty::union(
                    object
                        .fields()
                        .iter()
                        .map(|(_, ty)| ty.clone())
                        .chain(object.keyed_fields().iter().map(|(_, ty)| ty.clone()))
                        .chain(object.rests().iter().map(|(_, ty)| ty.clone())),
                );
                object_keys = Some(crate::keys::shared_filter(&object));
                // A function in the object is given bound to it, as a read
                // gives it, where a value can be one.
                let bind = crate::block::has_function(&values);
                (Some(Iterate::Object { bind }), vec![keys, values])
            }
            Ty::List(element) => {
                let element = (*element).clone();
                let items = if two {
                    vec![Ty::Int, element]
                } else {
                    vec![element]
                };
                (Some(Iterate::List { positions: two }), items)
            }
            Ty::Range => (Some(Iterate::Range), vec![Ty::Int]),
            Ty::String => (Some(Iterate::String), vec![Ty::String]),
            Ty::Error => (None, vec![Ty::Error; 2]),
            other => {
                let diagnostic = Diagnostic::error(
                    format!(
                        "`for` iterates lists, ranges, strings and objects, not {}",
                        other.with_article()
                    ),
                    iterable_span,
                )
                .with_primary_label(format!("this is {}", other.with_article()));
                self.report(self.blame(diagnostic, &[iterable_span]));
                (None, vec![Ty::Error; 2])
            }
        };
        let names_wanted = iterate.map(Iterate::inputs);
        let iterate = match names_wanted {
            Some(wanted) if wanted != patterns.len() && !patterns.is_empty() => {
                let message = match iterate {
                    Some(Iterate::Object { .. }) => {
                        "`for` over an object takes two names, for each key and value"
                    }
                    Some(Iterate::List { .. } | Iterate::Pull { .. }) => {
                        "`for` over a list or an iterable takes one name, or two for each position and item"
                    }
                    Some(Iterate::Stream) => "`for` over a stream takes one name",
                    _ => "`for` over a range or a string takes one name",
                };
                let names_span = self
                    .span(patterns[0].syntax())
                    .cover(self.span(patterns[patterns.len() - 1].syntax()));
                self.report(Diagnostic::error(message, names_span).with_label(
                    iterable_span,
                    format!("this is {}", iterable.ty.with_article()),
                ));
                None
            }
            _ => iterate,
        };
        // A loop that is wrong still declares every name, so that its body
        // can be checked.
        let items = if iterate.is_some() {
            items
        } else {
            vec![Ty::Error; patterns.len()]
        };
        let spec = LoopSpec::For {
            iterate,
            iterable: iterable_node,
            pull,
            patterns,
            items,
            filter: expr.filter(),
            keys: object_keys,
        };
        self.run_loop(spec, expr.body(), span, statement)
    }

    /// How a `for` over `iterable`, at `at`, whose type as the language's
    /// own loops see it is `iterated`, pulls its items, if it does: for a
    /// type of its own with its own `Iterable`, and for any other type the
    /// language's own loops do not take but `Iterable` or `Stream` does.
    /// `two` says whether the loop takes positions too.
    fn pulled_loop(
        &mut self,
        iterable: &Typed,
        iterated: &Ty,
        at: Span,
        two: bool,
        span: Span,
    ) -> Option<Pulled> {
        let node = iterable.node?;
        let ty = &iterable.ty;
        if Self::fixed_behavior(ty) {
            return None;
        }
        let native = matches!(
            iterated,
            Ty::List(_) | Ty::Object(_) | Ty::Range | Ty::String | Ty::Error
        );
        let operand = crate::expr::Operand {
            node,
            ty: ty.clone(),
            span: at,
        };
        // Where the language's own loops take none of it, any type whose
        // every value `Iterable` gives items to is pulled from, a string
        // among the others in a union.
        let iterable_way = if native {
            self.has_own_behavior(ty, "Iterable", "iterate")
        } else {
            self.behavior_found(ty, "Iterable", "iterate")
        };
        if iterable_way {
            let iterator =
                self.behavior_call("Iterable", "iterate", &operand, &[], "`for`", span)?;
            let item = self.trait_argument("Iterator", &iterator.ty, span);
            let pull = self.def_ref(self.prelude.pull_next?, span).node?;
            return Some(Pulled {
                iterate: Iterate::Pull { positions: two },
                iterable: iterator.node?,
                pull,
                item,
            });
        }
        // Like an Iterable, a Stream can keep its state in an object.
        // Respect that implementation before offering key/value iteration.
        if self.behavior_found(ty, "Stream", "next") {
            let item = self.trait_argument("Stream", ty, span);
            let pull = self.def_ref(self.prelude.pull_stream?, span).node?;
            return Some(Pulled {
                iterate: Iterate::Stream,
                iterable: node,
                pull,
                item,
            });
        }
        None
    }

    /// The argument a value of type `ty` gives the prelude's trait
    /// `trait_name`, which takes one: what `Iterator<Int>` or a list, an
    /// iterator of its items, gives `Iterator`, read through the `impl`s
    /// that make the type's values the trait's. `Any` if none says.
    pub(crate) fn trait_argument(&self, trait_name: &str, ty: &Ty, span: Span) -> Ty {
        let Some(trait_def) = self.prelude.behaviors.get(trait_name).cloned() else {
            return Ty::Error;
        };
        let var = Arc::new(crate::ty::TypeVar::new(
            crate::ty::DeclId::At(span, crate::ty::Role::Param),
            "Item".into(),
        ));
        let wanted = Ty::Named(Arc::new(crate::ty::NamedTy::new(
            trait_def,
            vec![Ty::Var(var.clone())],
        )));
        let mut found: crate::infer::Found = std::collections::HashMap::new();
        crate::infer::unify(&wanted, ty, std::slice::from_ref(&var), &mut found, span);
        found.remove(var.id()).map_or(Ty::Any, |candidates| {
            Ty::union(candidates.into_iter().map(|(ty, _)| ty))
        })
    }

    /// `while c { … }`.
    pub(crate) fn while_expr(&mut self, expr: &WhileExpr, statement: bool) -> Typed {
        let span = self.span(expr.syntax());
        let spec = LoopSpec::While {
            condition: expr.condition(),
        };
        self.run_loop(spec, expr.body(), span, statement)
    }

    /// The bindings from outside `nodes` that code in them assigns to:
    /// those it carries if they are a loop's parts. A name assigned to
    /// inside may be a binding declared inside, which hides one outside;
    /// carrying the outer one too does no harm, since a carried binding a
    /// loop does not change keeps its value.
    ///
    /// Calling a call-only parameter changes the hidden state its calls
    /// take and leave, and so can giving it to another call, so code that
    /// names one carries its state too.
    pub(crate) fn assigned_in(&self, nodes: &[&SyntaxNode]) -> Vec<BindingId> {
        let mut carried: Vec<BindingId> = Vec::new();
        for node in nodes
            .iter()
            .flat_map(|node| GreenRef::of(node).descendants())
        {
            if let Some(name) = node.assignment_target() {
                if let Some((id, _)) = self.scopes.lookup(name)
                    && self.scopes.bindings[id.0].mut_range.is_some()
                {
                    carried.push(id);
                }
                continue;
            }
            if node.kind() == SyntaxKind::NameRef
                && let Some(text) = node.name()
                && let Some((id, _)) = self.scopes.lookup(text)
                && let Some(state) = self.scopes.bindings[id.0].call_only
            {
                carried.push(state);
            }
        }
        carried.sort();
        carried.dedup();
        carried
    }

    /// Checks a loop, whose body is `body`.
    ///
    /// The bindings a loop carries take, at the start of each iteration,
    /// the values the iteration before ended with, so their types depend
    /// on the body, which depends on their types. The body is checked with
    /// each carried binding at the type it has before the loop, widened,
    /// then again with the union of that and the types it ends iterations
    /// with, widened, until those types stop growing. Only the last check
    /// is kept: the others are undone. A written type pins a binding, so
    /// it never grows.
    ///
    /// The types grow at every check but the last, so the checks end if
    /// the types stop growing. Widening bounds how many times a type can
    /// grow by literal types, since a body names finitely many, and so
    /// bounds it for a body whose bindings are only ever numbers, strings,
    /// booleans, `none`, ranges, and lists and objects of a fixed depth.
    /// But a value can hold the one from the iteration before, as in
    /// `xs := [xs]`, whose type grows deeper at every check and never
    /// stops. So the body is checked at most [`MAX_ROUNDS`] times, which
    /// is far more than a loop whose types do stop needs, unless it chains
    /// that many bindings through one another. A binding still growing
    /// then is reported, and has the type of an error.
    ///
    /// A `return` in the body stops the loop, and returns from the callable
    /// around it: after the loop, which must be a statement there, the
    /// callable's body, or the loop around this one, ends too if it did.
    fn run_loop(
        &mut self,
        spec: LoopSpec,
        body: Option<BlockExpr>,
        span: Span,
        statement: bool,
    ) -> Typed {
        let mark = self.steps_mark();
        // Pulling a stream is itself ordered, even if the body only
        // breaks. Schedule the loop slot, not the empty object that a
        // non-collecting loop gives back.
        if matches!(
            &spec,
            LoopSpec::For {
                iterate: Some(Iterate::Stream),
                ..
            }
        ) {
            self.ordered_at(span);
        }
        let mut parts: Vec<&SyntaxNode> = body.iter().map(BlockExpr::syntax).collect();
        let filter = match &spec {
            LoopSpec::For { filter, .. } => filter.as_ref(),
            LoopSpec::While { condition } => condition.as_ref(),
        };
        parts.extend(filter.map(Expr::syntax));
        let carried = self.assigned_in(&parts);
        // Each value before the loop is used by it, or after it if it runs
        // no iterations.
        let initial: Vec<Version> = carried
            .iter()
            .map(|id| {
                let version = &mut self.scopes.bindings[id.0].current;
                version.read = true;
                version.clone()
            })
            .collect();
        let written: Vec<Option<Ty>> = carried
            .iter()
            .map(|id| {
                let binding = &self.scopes.bindings[id.0];
                binding.written.as_ref().map(|(ty, _)| ty.clone())
            })
            .collect();
        let mut entries: Vec<Entry> = initial
            .iter()
            .zip(&written)
            .map(|(version, written)| Entry {
                ty: written.clone().unwrap_or_else(|| version.ty.widen()),
                assigned: version.assigned.clone(),
            })
            .collect();

        let mut rounds = 1;
        let round = loop {
            let checkpoint = self.checkpoint();
            let round = self.loop_round(&spec, body.as_ref(), &carried, &entries, span);
            let next: Vec<Ty> = entries
                .iter()
                .enumerate()
                .map(|(index, entry)| match &written[index] {
                    Some(written) => written.clone(),
                    // A value that is wrong has been reported, and says
                    // nothing about the type.
                    None => Ty::union(
                        std::iter::once(entry.ty.clone()).chain(
                            round
                                .context
                                .exits
                                .iter()
                                .map(|exit| exit.carried[index].ty.clone())
                                .filter(|ty| *ty != Ty::Error),
                        ),
                    )
                    .widen(),
                })
                .collect();
            let growing: Vec<usize> = (0..entries.len())
                .filter(|index| !next[*index].fits(&entries[*index].ty))
                .collect();
            if growing.is_empty() {
                self.keep(checkpoint);
                break round;
            }
            for (index, entry) in entries.iter_mut().enumerate() {
                entry.assigned = join_assigned(
                    std::iter::once(&entry.assigned[..]).chain(
                        round
                            .context
                            .exits
                            .iter()
                            .map(|exit| &exit.carried[index].assigned[..]),
                    ),
                );
                entry.ty = next[index].clone();
            }
            self.restore(checkpoint);
            // The last check is the one kept, growing or not.
            if rounds + 1 < MAX_ROUNDS {
                rounds += 1;
                continue;
            }
            for index in &growing {
                entries[*index].ty = Ty::Error;
            }
            let last = self.loop_round(&spec, body.as_ref(), &carried, &entries, span);
            for index in growing {
                self.report_growing(carried[index], &entries[index], span);
            }
            break last;
        };
        let Round {
            body: body_id,
            context,
            control,
            value,
            collect,
            guarded,
        } = round;
        self.statement_guards = crate::StatementGuards {
            result: guarded,
            ..Default::default()
        };

        let node = self.loop_node(&spec, body_id, &initial, &context, control, collect, span);
        let loop_slot = node.map(|node| self.slot(node));
        // A loop with ordered code in it runs where it is written.
        if let Some(slot) = loop_slot
            && self.stepped_since(mark)
        {
            self.step_slot(slot, span);
        }

        // Each carried binding the loop changes takes its value from the
        // loop's. Its type is the union over every iteration, widened.
        for (index, (id, input)) in context.carried.iter().enumerate() {
            let changed = context
                .exits
                .iter()
                .any(|exit| exit.carried[index].slot != Some(*input));
            if !changed {
                continue;
            }
            let slot = loop_slot.map(|loop_slot| {
                let load = self.load(loop_slot, span);
                let field = u32::try_from(index).expect("fewer than 2 ** 32 bindings");
                let node = self.add(NodeKind::Field(load, field), span);
                self.slot(node)
            });
            let mut version = self.version(slot, entries[index].ty.clone(), span);
            version.assigned = join_assigned(
                std::iter::once(&initial[index].assigned[..]).chain(
                    context
                        .exits
                        .iter()
                        .map(|exit| &exit.carried[index].assigned[..]),
                ),
            );
            version.read = true;
            self.set_version(*id, version);
        }
        self.after_returns(&context, loop_slot, collect, statement, span);

        if !collect {
            let unit = self.empty_object(span);
            if guarded && let Some(slot) = loop_slot {
                return self.guarded(unit, &[slot], span);
            }
            return unit;
        }
        let ty = Ty::List(Arc::new(value.ty.widen()));
        let Some(loop_slot) = loop_slot else {
            return Typed { node: None, ty };
        };
        let load = self.load(loop_slot, span);
        let field = u32::try_from(context.carried.len()).expect("fewer than 2 ** 32 bindings");
        Typed::new(self.add(NodeKind::Field(load, field), span), ty)
    }

    /// After a loop at `span` whose iterations can return, in `context`,
    /// whose value is in `loop_slot`: if it returned, what is around it
    /// returns too, with the value it returned. The loop must be a
    /// `statement` for that.
    fn after_returns(
        &mut self,
        context: &LoopContext,
        loop_slot: Option<SlotAt>,
        collect: bool,
        statement: bool,
        span: Span,
    ) {
        let returns: Vec<&ExitPlan> = context
            .exits
            .iter()
            .filter(|exit| exit.kind == ExitKind::Return)
            .collect();
        if returns.is_empty() {
            return;
        }
        if !statement {
            for exit in &returns {
                self.report(
                    Diagnostic::error(
                        "`return` can only leave a loop that is a statement",
                        exit.span,
                    )
                    .with_label(span, "this loop is used as a value")
                    .with_help("collect the loop's values first, then return after it"),
                );
            }
            return;
        }
        let ty = Ty::union(returns.iter().map(|exit| exit.ty.clone()));
        let at = u32::try_from(context.carried.len() + usize::from(collect))
            .expect("fewer than 2 ** 32 bindings");
        let field = |this: &mut Self, index: u32| {
            loop_slot.map(|loop_slot| {
                let load = this.load(loop_slot, span);
                let node = this.add(NodeKind::Field(load, index), span);
                this.slot(node)
            })
        };
        let returned = field(self, at);
        let value = field(self, at + 1);
        // What is around the loop: a callable's body, which ends there, or
        // another loop, which returns too.
        let kind = if self.flow.loops.last().is_some_and(|outer| outer.callable) {
            ExitKind::Stop
        } else {
            ExitKind::Return
        };
        self.plan_open(true);
        self.exit(kind, Some(value), ty, span);
        let then = self.plan_close(true);
        self.plan_branch(true, returned.map(Selector::If), vec![then, Vec::new()]);
    }

    /// Reports a binding the loop at `span` carries, whose type still grew
    /// after the body was checked [`MAX_ROUNDS`] times. `entry` holds the
    /// assignments that gave it its values.
    fn report_growing(&mut self, id: BindingId, entry: &Entry, span: Span) {
        let shown = quoted(&self.scopes.bindings[id.0].name);
        let at = entry
            .assigned
            .iter()
            .find(|assigned| span.range.contains_range(assigned.span.range))
            .map_or(span, |assigned| assigned.span);
        self.report(
            Diagnostic::error(
                format!("the type of {shown} grows with every iteration of this loop"),
                at,
            )
            .with_label(span, "in this loop")
            .with_note(format!(
                "each iteration gives {shown} a value that holds the one before, so no type holds them all"
            )),
        );
    }

    /// Checks a loop's body once, with each carried binding of type
    /// `entries` at the start of each iteration.
    fn loop_round(
        &mut self,
        spec: &LoopSpec,
        body: Option<&BlockExpr>,
        carried: &[BindingId],
        entries: &[Entry],
        span: Span,
    ) -> Round {
        let (filter, collect) = match spec {
            LoopSpec::For { filter, .. } => (filter.as_ref(), true),
            LoopSpec::While { condition } => (condition.as_ref(), false),
        };
        let item_count = match spec {
            LoopSpec::For {
                iterate: Some(iterate),
                ..
            } => iterate.inputs(),
            LoopSpec::For { patterns, .. } => patterns.len(),
            LoopSpec::While { .. } => 0,
        };

        // Each item can fail if what is iterated can, and the carried
        // bindings' values, which iterations make, are taken to.
        // A pulled item comes from a call, which can fail.
        let iterable_fails = match spec {
            LoopSpec::For {
                iterate: Some(iterate),
                ..
            } if iterate.pulls() => true,
            LoopSpec::For {
                iterable: Some(iterable),
                ..
            } => self.builder.fails(*iterable),
            _ => false,
        };
        let body_id = self.builder.begin_body(item_count + carried.len());
        self.set_body_kind(body_id, crate::failure::BodyKind::Loop);
        for index in 0..item_count {
            self.builder.set_input_fails(body_id, index, iterable_fails);
        }
        for index in 0..carried.len() {
            self.builder
                .set_input_fails(body_id, item_count + index, true);
        }
        let depth = self.builder.depth();
        let input = |builder: &gcsl2_runtime::ir::ProgramBuilder, index: usize| {
            SlotAt::at(builder, depth, builder.input(index))
        };
        let inputs: Vec<(BindingId, SlotAt)> = carried
            .iter()
            .enumerate()
            .map(|(index, id)| (*id, input(&self.builder, item_count + index)))
            .collect();
        let branch = self.branch(&[], |this| {
            this.flow.loops.push(LoopContext {
                callable: false,
                carried: inputs.clone(),
                exits: Vec::new(),
                plan: vec![Vec::new()],
                result: None,
                thunk: None,
            });
            // Its steps, those of its filter or condition first, are items
            // of its plan.
            this.begin_steps(true);
            // Each iteration starts with the values the one before ended
            // with.
            for ((id, slot), entry) in inputs.iter().zip(entries) {
                let mut version = this.version(Some(*slot), entry.ty.clone(), span);
                version.assigned = entry.assigned.clone();
                version.read = true;
                this.set_version(*id, version);
            }
            this.scopes.push();
            // A `for`'s names can be used in its filter and its body.
            if this.recorder.is_some()
                && matches!(spec, LoopSpec::For { .. })
                && let Some(body) = body
            {
                let inside = this.inside_braces(body.syntax());
                // From the body's `{`, so that it holds the body's scope.
                let start = filter.map_or(body.syntax().text_range().start(), |filter| {
                    filter.syntax().text_range().start()
                });
                let range = gcsl2_diagnostics::TextRange::new(start, inside.range.end());
                this.note_scope(Span::new(inside.file, range), false);
            }
            if let LoopSpec::For {
                patterns, items, ..
            } = spec
            {
                // Without anything to iterate, the names have no values, and
                // are not reported unused: the loop is wrong already.
                let iterates = matches!(
                    spec,
                    LoopSpec::For {
                        iterate: Some(_),
                        ..
                    }
                );
                for (index, (pattern, ty)) in patterns.iter().zip(items).enumerate() {
                    let slot = iterates.then(|| input(&this.builder, index));
                    this.declare_pattern(pattern, slot, ty.clone());
                }
            }

            // The filter or condition decides whether the body runs.
            let gate = filter.map(|gate| {
                let what = match spec {
                    LoopSpec::For { .. } => "the filter of `for`",
                    LoopSpec::While { .. } => "the condition of `while`",
                };
                let typed = this.condition(gate, what);
                let facts = this.facts(gate);
                // The gate can change bindings itself, in a block.
                let after_gate = this.snapshot();
                (typed.node.map(|node| this.slot(node)), facts, after_gate)
            });
            if let Some((_, facts, _)) = &gate {
                this.assume(&facts.when_true);
                this.plan_open(true);
            }

            this.statement_guards = Default::default();
            let value = body.map_or(Typed::ERROR, |body| {
                this.flow.control = true;
                this.expr(&Expr::Block(body.clone()))
            });
            // A `for` whose body gives `{}` is there for what it changes,
            // and gives `{}` too.
            let collect = collect && value.ty.unfold() != &Ty::empty_object();
            let statement_guards = this.statement_guards;
            if !this.flow.diverging {
                // The body's last expression is its value, so the block
                // did not put it in the plan. Run a guard in that
                // position before advancing to the next iteration.
                if let Some(node) = value.node
                    && statement_guards.result
                {
                    let slot = this.slot(node);
                    this.plan_guard(true, slot);
                }
                let collected = collect.then(|| value.node.map(|node| this.slot(node)));
                this.exit(ExitKind::Next, collected, value.ty.clone(), span);
            }

            if let Some((slot, _, after_gate)) = gate {
                let then = this.plan_close(true);
                // When the gate is closed, the bindings have the values the
                // gate left them with.
                let kind = match spec {
                    LoopSpec::For { .. } => ExitKind::Skip,
                    LoopSpec::While { .. } => ExitKind::Stop,
                };
                let context = this.flow.loops.last_mut().expect("this loop");
                let index = context.exits.len();
                context.exits.push(ExitPlan {
                    kind,
                    carried: after_gate,
                    value: None,
                    ty: Ty::Never,
                    span,
                });
                let selector = slot.map(Selector::If);
                this.plan_branch(true, selector, vec![then, vec![PlanItem::Exit(index)]]);
            }
            let unplanned = this.end_steps();
            debug_assert!(unplanned.is_empty(), "a loop's steps are planned");

            let plan = this
                .flow
                .loops
                .last_mut()
                .expect("this loop")
                .plan
                .pop()
                .expect("the loop's own sequence");
            let control = this.control_node(&plan, span);
            let guarded = !collect && plan.iter().any(PlanItem::has_guard);
            this.pop_scope();
            let context = this.flow.loops.pop().expect("this loop");
            Round {
                body: body_id,
                context,
                control,
                value,
                collect,
                guarded,
            }
        });
        self.builder.end_body();
        branch.value
    }

    /// The point checking has reached, to go back to with
    /// [`restore`](Self::restore) after checking code on trial, as a
    /// loop's body or a lambda's is.
    pub(crate) fn checkpoint(&mut self) -> Checkpoint {
        self.trials.depth += 1;
        Checkpoint {
            builder: self.builder.checkpoint(),
            explained: self
                .explaining
                .as_ref()
                .map_or(0, |parts| parts.found.len()),
            diagnostics: self.diagnostics.len(),
            bindings: self.scopes.bindings.len(),
            warned: self.scopes.warned(),
            defs: self.defs_checkpoint(),
            statics: self.trials.statics.len(),
            bodies: self.builder.body_count(),
            clashes: self.reported_clashes.len(),
            too_deep: self.too_deep,
            units: self.trials.units.len(),
            pending_fields: self.pending_fields.len(),
            branch_sources: self.branch_sources.len(),
            steps: self.steps_gathered(),
        }
    }

    /// Keeps what was checked since `checkpoint`, which is not gone back
    /// to.
    pub(crate) fn keep(&mut self, checkpoint: Checkpoint) {
        self.builder.keep(checkpoint.builder);
        self.trials.end();
    }

    /// Goes back to `checkpoint`, forgetting the nodes, diagnostics and
    /// bindings made since. Changes to the versions of bindings from before
    /// it are undone by [`branch`](Self::branch), in which a loop's body is
    /// checked.
    ///
    /// Going back costs as much as what was made since, not as much as
    /// everything made so far: what is undone is kept in the order it was
    /// made, or logged as it changes.
    pub(crate) fn restore(&mut self, checkpoint: Checkpoint) {
        // Units checked on trial are checked again when next needed.
        self.restore_units(checkpoint.units);
        self.pending_fields.truncate(checkpoint.pending_fields);
        self.branch_sources.truncate(checkpoint.branch_sources);
        self.builder.restore(checkpoint.builder);
        if let Some(parts) = &mut self.explaining {
            parts.found.truncate(checkpoint.explained);
        }
        self.forget_diagnostics(checkpoint.diagnostics);
        if !self.constants.is_empty() {
            for index in checkpoint.bindings..self.scopes.bindings.len() {
                self.constants.remove(&BindingId(index));
            }
        }
        self.scopes.bindings.truncate(checkpoint.bindings);
        self.imported
            .forget_from(&crate::block::BindingId(checkpoint.bindings));
        self.scopes.restore_warned(checkpoint.warned);
        self.restore_defs(checkpoint.defs);
        for binding in self.trials.statics.drain(checkpoint.statics..) {
            self.static_values.remove(&binding);
            self.scopes.bindings[binding.0].declared = Ty::Error;
            self.scopes.bindings[binding.0].current.ty = Ty::Error;
        }
        self.restore_generics(checkpoint.bodies);
        // Forget dispatches whose calls were not reached.
        self.forget_bodies(checkpoint.bodies);
        self.dispatches.clear();
        self.reported_clashes.truncate(checkpoint.clashes);
        // A report of nesting too deeply made on trial is forgotten with
        // it, so that it is made again.
        self.too_deep = checkpoint.too_deep;
        // So are the steps made on trial, whose slots are gone.
        self.take_steps(checkpoint.steps);
        self.last_step = None;
        self.trials.end();
    }

    /// The loop node, unless a part of it is wrong.
    #[allow(clippy::too_many_arguments, reason = "the parts of one loop")]
    fn loop_node(
        &mut self,
        spec: &LoopSpec,
        body: BodyId,
        initial: &[Version],
        context: &LoopContext,
        control: Option<NodeId>,
        collect: bool,
        span: Span,
    ) -> Option<NodeId> {
        let (iterate, iterable, pull, keys) = match spec {
            LoopSpec::For {
                iterate,
                iterable,
                pull,
                keys,
                ..
            } => (
                iterate.as_ref().copied()?,
                Some((*iterable)?),
                *pull,
                keys.clone(),
            ),
            LoopSpec::While { .. } => (Iterate::Nothing, None, None, None),
        };
        let initial: Option<Vec<SlotRef>> = initial
            .iter()
            .map(|version| version.slot.map(|slot| self.slot_ref(slot)))
            .collect();
        let exits: Option<Vec<Exit>> = context
            .exits
            .iter()
            .map(|exit| {
                let carried: Option<Vec<Slot>> = exit
                    .carried
                    .iter()
                    .map(|version| version.slot.map(|slot| slot.slot))
                    .collect();
                let value = match exit.value {
                    Some(value) => Some(value?.slot),
                    None => None,
                };
                Some(Exit {
                    kind: exit.kind,
                    carried: carried?,
                    value,
                })
            })
            .collect();
        let node = LoopNode {
            iterate,
            iterable,
            pull,
            body,
            initial: initial?,
            control: control?,
            exits: exits?,
            collect,
            returns: context
                .exits
                .iter()
                .any(|exit| exit.kind == ExitKind::Return),
            keys,
        };
        Some(self.add(NodeKind::Loop(Box::new(node)), span))
    }

    /// The node that follows `plan` to the index of the exit an iteration
    /// takes. Plans nest only as deeply as the code they come from, which
    /// the parser bounds.
    fn control_node(&mut self, plan: &[PlanItem], span: Span) -> Option<NodeId> {
        let end = self.add(NodeKind::Unreachable, span);
        self.plan_node(plan, end, span, &mut |this, index| {
            let index = i64::try_from(index).expect("fewer than 2 ** 63 exits");
            Some(this.add(NodeKind::Const(Value::Int(Int::from(index))), span))
        })
    }

    /// The node that follows `plan`, then `next` if the plan does not end
    /// the iteration. An exit gives the node `leaf` makes from its index.
    pub(crate) fn plan_node(
        &mut self,
        plan: &[PlanItem],
        next: NodeId,
        span: Span,
        leaf: &mut dyn FnMut(&mut Self, usize) -> Option<NodeId>,
    ) -> Option<NodeId> {
        let mut node = next;
        for item in plan.iter().rev() {
            node = match item {
                PlanItem::Boundary => node,
                PlanItem::Defer(slot) => {
                    let cleanup = self.load(*slot, span);
                    self.add(
                        NodeKind::Defer {
                            body: node,
                            cleanup,
                        },
                        span,
                    )
                }
                PlanItem::EndDefers(count) => self.add(
                    NodeKind::EndDefers {
                        count: *count,
                        next: node,
                    },
                    span,
                ),
                PlanItem::Exit(index) => leaf(self, *index)?,
                PlanItem::Guard(slot) => {
                    let guard = self.load(*slot, span);
                    self.add(NodeKind::Guarded(vec![guard, node]), span)
                }
                PlanItem::Branch(selector, arms) => {
                    let arms: Option<Vec<NodeId>> = arms
                        .iter()
                        .map(|arm| self.plan_node(arm, node, span, leaf))
                        .collect();
                    let arms = arms?;
                    match selector {
                        Selector::If(slot) => {
                            let condition = self.load(*slot, span);
                            let [then, otherwise] = arms[..] else {
                                unreachable!("an `if` has two branches");
                            };
                            self.add(
                                NodeKind::If {
                                    condition,
                                    branches: [then, otherwise],
                                },
                                span,
                            )
                        }
                        Selector::Match(slot, tests, guards) => {
                            let scrutinee = self.load(*slot, span);
                            self.add(
                                NodeKind::Match {
                                    scrutinee,
                                    tests: tests.clone(),
                                    arms,
                                    guards: guards.clone(),
                                },
                                span,
                            )
                        }
                    }
                }
            };
        }
        Some(node)
    }
}
