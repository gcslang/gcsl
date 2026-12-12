//! Branches: how bindings change along them, and what they learn about
//! types.
//!
//! # Changing a binding in a branch
//!
//! Each value a binding takes is a [`Version`] with a slot and a type of
//! its own. Every change to a binding's version is logged, with the version it
//! replaced. A branch is checked like straight-line code; afterwards its
//! changes to bindings from outside it are undone, and remembered as the
//! versions the branch ends with. Once every branch is checked, each
//! binding a branch changed gets a new version whose slot chooses among the
//! branches' versions the way the branches were chosen: `if c { x := 1 }`
//! gives `x` a slot that is `if c { 1 } else { x as it was }`. So a branch
//! that assigns is as unordered and lazy as one that does not. A binding whose
//! type is inferred has the union of the branches' types after them.
//!
//! A branch that never finishes, because it always leaves a loop, has the
//! type `Never` and gives nothing to merge.
//!
//! # Narrowing
//!
//! A condition such as `x is Int` or `x == "debug"` tells the branches it
//! chooses between something about `x`'s type. That knowledge is a
//! narrowing: a binding's version, with the type it is known to have. It
//! holds while the binding keeps that version, so changing the binding
//! forgets it.

use std::sync::Arc;

use gcsl2_diagnostics::{Diagnostic, Span, TextRange};
use gcsl2_runtime::ir::{NodeId, NodeKind, ObjectNode};
use gcsl2_runtime::{Int, Value};
use gcsl2_syntax::SyntaxKind;
use gcsl2_syntax::ast::{
    BinaryOp, CompareOp, ElseBranch, Expr, IfExpr, IsExpr, NameRef, PrefixOp, TypeExpr,
};
use gcsl2_syntax::literal::{Number, parse_number};
use gcsl2_syntax::string::{Cooked, Piece, cook};

use crate::block::{Assigned, BindingId, Version, join_assigned};
use crate::control::Selector;
use crate::expr::quoted;
use crate::test::Test;
use crate::ty::{FnTy, Literal, ObjectTy, ParamTy};
use crate::{Checker, SlotAt, Ty, Typed};

/// What is known about a binding's type while it keeps one version.
#[derive(Clone)]
pub(crate) struct Narrowing {
    binding: BindingId,
    seq: u64,
    ty: Ty,
}

/// What is known about a binding's type: that while it has the version
/// numbered `seq`, its value is of type `ty`.
#[derive(Clone)]
pub(crate) struct Fact {
    binding: BindingId,
    seq: u64,
    ty: Ty,
}

impl Fact {
    /// That the version of the binding `read` was read, is of type `ty`.
    pub(crate) fn about(read: &Read, ty: Ty) -> Self {
        Self {
            binding: read.binding,
            seq: read.seq,
            ty,
        }
    }
}

/// A name's read of a binding: which binding and version it read, the
/// type it was known to have then, and the assignments that may have given
/// that version its value.
#[derive(Clone, Debug)]
pub(crate) struct Read {
    pub(crate) binding: BindingId,
    pub(crate) seq: u64,
    pub(crate) ty: Ty,
    pub(crate) assigned: Arc<[Assigned]>,
}

impl Read {
    /// A read of `version` of binding `binding`, known to be of type `ty`.
    pub(crate) fn of(version: &Version, binding: BindingId, ty: Ty) -> Self {
        Self {
            binding,
            seq: version.seq,
            ty,
            assigned: version.assigned.clone(),
        }
    }
}

/// What a condition tells about bindings' types: when it is true, and when
/// it is false.
#[derive(Default)]
pub(crate) struct Facts {
    pub(crate) when_true: Vec<Fact>,
    pub(crate) when_false: Vec<Fact>,
}

impl Facts {
    fn swapped(self) -> Facts {
        Facts {
            when_true: self.when_false,
            when_false: self.when_true,
        }
    }

    /// What `left op right` tells, given what each side tells: both
    /// sides' facts hold when an `and` is true, and when an `or` is false.
    /// Any other operator tells nothing.
    pub(crate) fn joined(mut self, op: BinaryOp, right: Facts) -> Facts {
        match op {
            BinaryOp::And => {
                self.when_true.extend(right.when_true);
                self.when_false.clear();
                self
            }
            BinaryOp::Or => {
                self.when_false.extend(right.when_false);
                self.when_true.clear();
                self
            }
            _ => Facts::default(),
        }
    }
}

/// Flow of control and binding versions within one body. A new unit
/// starts with no knowledge from the caller's branches or loop exits.
#[derive(Default)]
pub(crate) struct Flow {
    /// Each version a change replaced, in order, for rollback.
    pub(crate) changes: Vec<(BindingId, Version)>,
    /// Earlier versions may still be used on another path.
    pub(crate) branch_start: u64,
    /// What is known about bindings' types, latest last.
    pub(crate) narrowings: Vec<Narrowing>,
    /// Whether the current path already left its branch for good.
    pub(crate) diverging: bool,
    /// The loops being checked, innermost last.
    pub(crate) loops: Vec<crate::control::LoopContext>,
    /// Whether the very next expression can use break and continue.
    pub(crate) control: bool,
}

impl Flow {
    pub(crate) fn suspend(&mut self, next_seq: u64) -> Self {
        std::mem::replace(
            self,
            Self {
                branch_start: next_seq,
                ..Self::default()
            },
        )
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.changes.is_empty() && self.narrowings.is_empty() && self.loops.is_empty()
    }

    /// Restore outer bindings in reverse assignment order. Swapping the
    /// versions makes the undo log itself the branch result. Stable sort
    /// keeps the last assignment first for each binding, even if that
    /// binding changed repeatedly in nested branches.
    fn restore_bindings(
        &mut self,
        scopes: &mut crate::block::Scopes,
        mark: usize,
        bindings_before: usize,
    ) -> Vec<(BindingId, Version)> {
        let mut ends = self.changes.split_off(mark);
        ends.reverse();
        ends.retain_mut(|(id, version)| {
            if id.0 >= bindings_before {
                return false;
            }
            std::mem::swap(version, &mut scopes.bindings[id.0].current);
            true
        });
        ends.sort_by_key(|(id, _)| *id);
        ends.dedup_by_key(|(id, _)| *id);
        ends
    }
}

/// A checked branch: its value, the versions it leaves the bindings it
/// changed from outside it with, and whether it never finishes.
pub(crate) struct Branch<T> {
    pub(crate) value: T,
    pub(crate) ends: Vec<(BindingId, Version)>,
    pub(crate) diverges: bool,
}

impl Checker<'_> {
    /// A new version of a binding, of type `ty`, held in `slot`, given at
    /// `span`.
    pub(crate) fn version(&mut self, slot: Option<SlotAt>, ty: Ty, span: Span) -> Version {
        let seq = self.next_seq;
        self.next_seq += 1;
        Version {
            slot,
            seq,
            read: false,
            span,
            ty,
            assigned: Arc::new([]),
        }
    }

    /// Gives binding `id` the version `version`, logging the change.
    pub(crate) fn set_version(&mut self, id: BindingId, version: Version) {
        let old = std::mem::replace(&mut self.scopes.bindings[id.0].current, version);
        self.flow.changes.push((id, old));
    }

    /// The type binding `id` is known to have now.
    pub(crate) fn narrowed(&self, id: BindingId) -> Ty {
        let binding = &self.scopes.bindings[id.0];
        self.flow
            .narrowings
            .iter()
            .rev()
            .find(|narrowing| narrowing.binding == id && narrowing.seq == binding.current.seq)
            .map_or_else(
                || binding.current.ty.clone(),
                |narrowing| narrowing.ty.clone(),
            )
    }

    /// A read at `span` of binding `id`, from `slot`, narrowed to `ty`, and
    /// converted to it as a parameter of that type converts its argument:
    /// a value narrowed to a built-in type, as by `is String`, loses its
    /// marks, and so does one narrowed to a union of built-in and distinct
    /// types that carries the mark of none of the distinct ones. A value
    /// narrowed to a distinct type, a trait or `Any` keeps them, as does
    /// one whose binding's type holds no marked value.
    pub(crate) fn narrowed_load(
        &mut self,
        id: BindingId,
        ty: &Ty,
        slot: SlotAt,
        span: Span,
    ) -> NodeId {
        use gcsl2_runtime::ir::Coercion;
        let load = self.load(slot, span);
        let base = &self.scopes.bindings[id.0].current.ty;
        let marked = |member: &Ty| matches!(member, Ty::Any | Ty::Var(_) | Ty::Named(_));
        if *base == *ty || !written_members(base, true).any(marked) {
            return load;
        }
        let mut tests = Vec::new();
        let mut plain = false;
        for member in written_members(ty, false) {
            match member {
                Ty::Any | Ty::Var(_) => return load,
                Ty::Named(named) if named.def.is_trait() => return load,
                Ty::Named(named) if !named.def.is_alias() => tests.push(named.mark_test()),
                Ty::Never | Ty::Error => {}
                _ => plain = true,
            }
        }
        if !plain {
            return load;
        }
        let strip = |this: &mut Self, value: NodeId| {
            this.add(
                NodeKind::Coerce(value, Arc::new(Coercion::Plain(None))),
                span,
            )
        };
        if tests.is_empty() {
            return strip(self, load);
        }
        // One that carries the mark of a distinct type it names, as a
        // distinct type over that one does, is of that type, and keeps it.
        let condition = self.add(NodeKind::Is(tests, load), span);
        let kept = self.load(slot, span);
        let value = self.load(slot, span);
        let stripped = strip(self, value);
        self.add(
            NodeKind::If {
                condition,
                branches: [kept, stripped],
            },
            span,
        )
    }

    /// Takes `facts` as known from here on. Each holds while its binding
    /// keeps the version it is about, so a fact about a binding that has
    /// changed since it was learned tells nothing.
    pub(crate) fn assume(&mut self, facts: &[Fact]) {
        for fact in facts {
            self.flow.narrowings.push(Narrowing {
                binding: fact.binding,
                seq: fact.seq,
                ty: fact.ty.clone(),
            });
        }
    }

    /// Checks one branch with `check`, knowing `facts`. Undoes its changes
    /// to bindings from before it, and returns them.
    pub(crate) fn branch<T>(
        &mut self,
        facts: &[Fact],
        check: impl FnOnce(&mut Self) -> T,
    ) -> Branch<T> {
        let bindings_before = self.scopes.bindings.len();
        let changes_mark = self.flow.changes.len();
        let narrowings_mark = self.flow.narrowings.len();
        let outer_start = std::mem::replace(&mut self.flow.branch_start, self.next_seq);
        let outer_diverging = std::mem::replace(&mut self.flow.diverging, false);
        self.assume(facts);
        let value = check(self);
        self.flow.narrowings.truncate(narrowings_mark);
        self.flow.branch_start = outer_start;
        let diverges = std::mem::replace(&mut self.flow.diverging, outer_diverging);

        let ends = self
            .flow
            .restore_bindings(&mut self.scopes, changes_mark, bindings_before);
        Branch {
            value,
            ends,
            diverges,
        }
    }

    /// After branches that ended with `ends`, of which those marked in
    /// `diverges` never finish, gives each binding they changed a version
    /// that `choose` makes from each branch's version, in order: a node
    /// that reads it, or `None` for a branch that never finishes. Its type
    /// is the union of theirs.
    pub(crate) fn merge(
        &mut self,
        ends: &[&[(BindingId, Version)]],
        diverges: &[bool],
        span: Span,
        mut choose: impl FnMut(&mut Self, Vec<Option<NodeId>>) -> Option<NodeKind>,
    ) {
        let mut changed: Vec<BindingId> = ends
            .iter()
            .zip(diverges)
            .filter(|(_, diverges)| !**diverges)
            .flat_map(|(ends, _)| ends.iter().map(|(id, _)| *id))
            .collect();
        changed.sort();
        changed.dedup();
        for id in changed {
            let before = &self.scopes.bindings[id.0].current;
            let versions: Vec<Option<&Version>> = ends
                .iter()
                .zip(diverges)
                .map(|(ends, diverges)| {
                    (!diverges).then(|| {
                        ends.binary_search_by_key(&id, |(binding, _)| *binding)
                            .map_or(before, |at| &ends[at].1)
                    })
                })
                .collect();
            let finishing: Vec<&Version> = versions.iter().flatten().copied().collect();
            if let [only] = finishing[..] {
                let only = only.clone();
                self.set_version(id, only);
                continue;
            }
            let ty = Ty::union(finishing.iter().map(|version| version.ty.clone()));
            let assigned = join_assigned(finishing.iter().map(|version| &version.assigned[..]));
            // `Some(None)` for a branch that never finishes, `None` for a
            // value that is wrong.
            let slots: Option<Vec<Option<SlotAt>>> = versions
                .iter()
                .map(|version| match version {
                    Some(version) => version.slot.map(Some),
                    None => Some(None),
                })
                .collect();
            let slot = slots.and_then(|slots| {
                let loads = slots
                    .into_iter()
                    .map(|slot| slot.map(|slot| self.load(slot, span)))
                    .collect();
                let kind = choose(self, loads)?;
                let node = self.add(kind, span);
                Some(self.slot(node))
            });
            let mut version = self.version(slot, ty, span);
            version.assigned = assigned;
            // The value before the branches, or one given in them, may be
            // used through this one; say nothing about it either way.
            version.read = true;
            self.set_version(id, version);
        }
    }

    /// `if c { … } else { … }`, its branches in control position if
    /// `control` is set.
    pub(crate) fn if_expr(&mut self, expr: &IfExpr, control: bool) -> Typed {
        let span = self.span(expr.syntax());
        let condition = expr.condition();
        let cond = condition.as_ref().map_or(Typed::ERROR, |condition| {
            self.condition(condition, "the condition of `if`")
        });
        let facts = condition
            .as_ref()
            .map(|condition| self.facts(condition))
            .unwrap_or_default();
        let cond_slot = cond.node.map(|node| self.slot(node));

        self.plan_open(control);
        // A branch's steps run only if it is chosen.
        self.never_guards = Default::default();
        let then = self.branch(&facts.when_true, |this| match expr.then_branch() {
            Some(block) => {
                let block_span = this.span(block.syntax());
                this.lazily(control, block_span, |this| {
                    this.flow.control = control;
                    this.expr(&Expr::Block(block))
                })
            }
            None => Typed::ERROR,
        });
        let mut guards = self.branch_never_guards(&then);
        let then_plan = self.plan_close(control);
        self.plan_open(control);
        self.never_guards = Default::default();
        let otherwise = self.branch(&facts.when_false, |this| match expr.else_branch() {
            Some(ElseBranch::Block(block)) => {
                let block_span = this.span(block.syntax());
                this.lazily(control, block_span, |this| {
                    this.flow.control = control;
                    this.expr(&Expr::Block(block))
                })
            }
            // Each `else if` nests another `if`, whose steps run only if it
            // is chosen.
            Some(ElseBranch::If(inner)) => {
                const COST: usize = 7;
                if !this.nest(COST, inner.syntax()) {
                    return Typed::ERROR;
                }
                let inner_span = this.span(inner.syntax());
                let typed = this.lazily(control, inner_span, |this| this.if_expr(&inner, control));
                this.depth -= COST;
                typed
            }
            None if expr.else_token().is_some() => Typed::ERROR,
            // A missing `else` gives `{}` if the branch gives `{}` or
            // never finishes, as one that only throws, asserts or assigns
            // does, and `none` otherwise (the language design, section 7).
            None if then.diverges
                || then.value.ty.unfold() == &Ty::Never
                || then.value.ty.unfold() == &Ty::empty_object() =>
            {
                this.empty_object(span)
            }
            None => Typed::new(this.add(NodeKind::Const(Value::None), span), Ty::None),
        });
        guards.merge(self.branch_never_guards(&otherwise));
        let else_plan = self.plan_close(control);
        self.plan_branch(
            control,
            cond_slot.map(Selector::If),
            vec![then_plan, else_plan],
        );

        let diverges = [then.diverges, otherwise.diverges];
        self.merge(
            &[&then.ends, &otherwise.ends],
            &diverges,
            span,
            |this, mut loads| {
                let condition = this.load(cond_slot?, span);
                // Both finish: a branch that does not leaves one version.
                let otherwise = loads.pop()??;
                let then = loads.pop()??;
                Some(NodeKind::If {
                    condition,
                    branches: [then, otherwise],
                })
            },
        );
        // After a branch that never finishes, what chose the other holds,
        // unless the other changed the binding it is about. The type
        // `Never` also rules out a branch finishing.
        let never = [
            then.value.ty.unfold() == &Ty::Never && then.value.node.is_some(),
            otherwise.value.ty.unfold() == &Ty::Never && otherwise.value.node.is_some(),
        ];
        // That holds only once the `if` has run, which it has if it is a
        // guard: see `block`.
        self.guard_facts = match [diverges[0] || never[0], diverges[1] || never[1]] {
            [true, false] if !diverges[0] => Some(facts.when_false.clone()),
            [false, true] if !diverges[1] => Some(facts.when_true.clone()),
            _ => None,
        };
        match diverges {
            [true, false] => self.assume(&facts.when_false),
            [false, true] => self.assume(&facts.when_true),
            [true, true] => self.flow.diverging = true,
            [false, false] => {}
        }

        let sources = [
            if then.diverges {
                Ty::Never
            } else {
                then.value.ty
            },
            if otherwise.diverges {
                Ty::Never
            } else {
                otherwise.value.ty
            },
        ];
        let ty = Ty::union(sources.iter().cloned());
        self.never_guards = guards;
        self.report_implicit_conflicts(&ty, span);
        let (Some(slot), Some(then), Some(otherwise)) =
            (cond_slot, then.value.node, otherwise.value.node)
        else {
            return Typed { node: None, ty };
        };
        let condition = self.load(slot, span);
        let node = self.add(
            NodeKind::If {
                condition,
                branches: [then, otherwise],
            },
            span,
        );
        self.branch_sources.record(node, &ty, sources);
        Typed::new(node, ty)
    }

    /// Whether running this branch reaches a `Never` guard, or computes
    /// a final expression of that type. A control exit has its own plan.
    pub(crate) fn branch_never_guards(&self, branch: &Branch<Typed>) -> crate::NeverGuards {
        let mut guards = self.never_guards;
        guards.result |= !branch.diverges
            && branch.value.node.is_some()
            && branch.value.ty.unfold() == &Ty::Never;
        guards
    }

    /// The empty object, `{}`, at `span`.
    pub(crate) fn empty_object(&mut self, span: Span) -> Typed {
        let node = self.add(
            NodeKind::Object(ObjectNode {
                keys: Box::default(),
                dynamic: Vec::new(),
                shape: Arc::default(),
                spreads: Vec::new(),
                fields: Vec::new(),
                definitions: None,
            }),
            span,
        );
        Typed::new(node, Ty::empty_object())
    }

    /// Checks `condition`, which `what` describes, and which must be a
    /// `Bool`.
    pub(crate) fn condition(&mut self, condition: &Expr, what: &str) -> Typed {
        let typed = self.expr(condition);
        if typed.ty == Ty::Error {
            self.note_use(self.span(condition.syntax()), &Ty::Bool);
        }
        if typed.ty.is_bool() || typed.ty == Ty::Error || typed.ty == Ty::Never {
            return typed;
        }
        let span = self.span(condition.syntax());
        let diagnostic = Diagnostic::error(
            format!("{what} must be a `Bool`, not {}", typed.ty.with_article()),
            span,
        )
        .with_primary_label(format!("this is {}", typed.ty.with_article()))
        .with_note("nothing but `true` and `false` is treated as true or false");
        self.report(self.blame(diagnostic, &[span]));
        Typed::ERROR
    }

    /// `x is T`.
    pub(crate) fn is_expr(&mut self, expr: &IsExpr) -> Typed {
        let operand = expr
            .operand()
            .map_or(Typed::ERROR, |operand| self.expr(&operand));
        // A type held in a variable is tested while the program runs.
        if let Some(TypeExpr::Name(name)) = expr.ty()
            && self.dynamic_type(&name).is_some()
        {
            let span = self.span(expr.syntax());
            let ty_span = self.span(name.syntax());
            let held = self.name_ref(&name);
            let bound = Self::dynamic_bound(&held.ty).unwrap_or(Ty::Error);
            if self.report_untestable(&operand.ty, &bound, ty_span) {
                return Typed {
                    node: None,
                    ty: Ty::Bool,
                };
            }
            let (Some(value), Some(ty)) = (operand.node, held.node) else {
                return Typed {
                    node: None,
                    ty: Ty::Bool,
                };
            };
            let node = self.add(NodeKind::TestType { value, ty }, span);
            return Typed::new(node, Ty::Bool);
        }
        let outer = self.implicit_scope.replace(operand.ty.clone());
        let pattern = expr.ty().and_then(|ty| self.type_expr(&ty, true));
        self.implicit_scope = outer;
        let (Some(node), Some(pattern)) = (operand.node, pattern) else {
            return Typed {
                node: None,
                ty: Ty::Bool,
            };
        };
        let span = self.span(expr.syntax());
        if let Some(ty) = expr.ty() {
            let ty_span = self.span(ty.syntax());
            if self.report_indistinct(&operand.ty, &pattern, ty_span) {
                return Typed {
                    node: None,
                    ty: Ty::Bool,
                };
            }
        }
        let slot = self.slot(node);
        let node = match self.type_test(slot, &pattern, span) {
            Test::Any => self.add(NodeKind::Const(Value::Bool(true)), span),
            Test::Kind(tests) => {
                let value = self.load(slot, span);
                self.add(NodeKind::Is(tests, value), span)
            }
            Test::Node(node) => node,
        };
        Typed::new(node, Ty::Bool)
    }

    /// What `condition`, already checked, tells about the types of the
    /// bindings it names.
    pub(crate) fn facts(&mut self, condition: &Expr) -> Facts {
        match condition {
            Expr::Paren(paren) => paren
                .expr()
                .map(|inner| self.facts(&inner))
                .unwrap_or_default(),
            Expr::Prefix(prefix) => match (prefix.op(), prefix.operand()) {
                (Some((PrefixOp::Not, _)), Some(operand)) => self.facts(&operand).swapped(),
                _ => Facts::default(),
            },
            Expr::Binary(binary) => {
                // A chain such as `a and b and c` is one node, walked from
                // its first operand on.
                let (first, steps) = binary.chain();
                let Some(first) = first else {
                    return Facts::default();
                };
                if !steps
                    .iter()
                    .all(|(op, ..)| matches!(op, BinaryOp::And | BinaryOp::Or))
                {
                    return Facts::default();
                }
                let mut facts = self.facts(&first);
                for (op, _, operand) in steps {
                    let Some(operand) = operand else {
                        return Facts::default();
                    };
                    let right = self.facts(&operand);
                    facts = facts.joined(op, right);
                }
                facts
            }
            Expr::Is(is) => {
                let (Some(operand), Some(ty)) = (is.operand(), is.ty()) else {
                    return Facts::default();
                };
                let Some((name, path)) = field_path(&operand) else {
                    return Facts::default();
                };
                let Some(read) = self.read_of(&name) else {
                    return Facts::default();
                };
                let outer = self
                    .implicit_scope
                    .replace(narrow_path(&read.ty, &path, &|ty| ty.clone()));
                let pattern = match &ty {
                    TypeExpr::Name(name) if self.dynamic_type(name).is_some() => {
                        self.dynamic_type(name)
                    }
                    _ => self.type_expr(&ty, false),
                };
                self.implicit_scope = outer;
                let Some(pattern) = pattern else {
                    return Facts::default();
                };
                Facts {
                    when_true: vec![Fact::about(
                        &read,
                        narrow_path(&read.ty, &path, &|ty| ty.intersect(&pattern)),
                    )],
                    when_false: vec![Fact::about(
                        &read,
                        narrow_path(&read.ty, &path, &|ty| ty.subtract(&pattern)),
                    )],
                }
            }
            Expr::Comparison(comparison) => {
                let operands: Vec<Expr> = comparison.operands().collect();
                let ops: Vec<CompareOp> = comparison.operators().map(|(op, _)| op).collect();
                let ([left, right], [op @ (CompareOp::Eq | CompareOp::Ne)]) =
                    (&operands[..], &ops[..])
                else {
                    return Facts::default();
                };
                // A name, or a field of one, compared with a literal.
                let ((name, path), literal) = match (field_path(left), field_path(right)) {
                    (Some(path), None) => match self.literal_of(right) {
                        Some(literal) => (path, literal),
                        None => return Facts::default(),
                    },
                    (None, Some(path)) => match self.literal_of(left) {
                        Some(literal) => (path, literal),
                        None => return Facts::default(),
                    },
                    _ => return Facts::default(),
                };
                let Some(read) = self.read_of(&name) else {
                    return Facts::default();
                };
                let facts = Facts {
                    when_true: vec![Fact::about(
                        &read,
                        narrow_path(&read.ty, &path, &|ty| ty.narrow_equal(&literal)),
                    )],
                    when_false: vec![Fact::about(
                        &read,
                        narrow_path(&read.ty, &path, &|ty| ty.subtract(&literal)),
                    )],
                };
                if *op == CompareOp::Eq {
                    facts
                } else {
                    facts.swapped()
                }
            }
            _ => Facts::default(),
        }
    }

    /// `diagnostic`, about the expressions at `spans`, with a label at each
    /// assignment that gave one of them, if it is a name, a type its
    /// binding was not declared with: a use that fails may fail because an
    /// assignment changed the type. Assignments within the declared type,
    /// widened, are not mentioned, since the declaration would have failed
    /// the same way.
    pub(crate) fn blame(&self, mut diagnostic: Diagnostic, spans: &[Span]) -> Diagnostic {
        const MOST: usize = 3;
        let mut labelled = Vec::new();
        for span in spans {
            let Some(read) = self.reads.get(span) else {
                continue;
            };
            let binding = &self.scopes.bindings[read.binding.0];
            let declared = binding.declared.widen();
            for assigned in read.assigned.iter() {
                if assigned.ty == Ty::Error
                    || assigned.ty.fits(&declared)
                    || labelled.contains(&assigned.span)
                    || labelled.len() == MOST
                {
                    continue;
                }
                labelled.push(assigned.span);
                diagnostic = diagnostic.with_label(
                    assigned.span,
                    format!(
                        "{} is given {} here",
                        quoted(&binding.name),
                        assigned.ty.with_article()
                    ),
                );
            }
        }
        diagnostic
    }

    /// What `name`, already checked, read: a fact about a name holds for
    /// the version it read, even if the binding changed after.
    pub(crate) fn read_of(&self, name: &NameRef) -> Option<Read> {
        self.reads.get(&self.span(name.syntax())).cloned()
    }

    /// The literal type of `expr`, if it is a literal: a number, perhaps
    /// negated, a boolean, `none`, or a string without interpolations.
    fn literal_of(&mut self, expr: &Expr) -> Option<Ty> {
        match expr {
            Expr::Literal(literal) => {
                let token = literal.token();
                literal_token_type(token.kind(), token.text(), false)
            }
            Expr::Prefix(prefix) => match (prefix.op()?, prefix.operand()?) {
                ((PrefixOp::Neg, _), Expr::Literal(literal)) => {
                    let token = literal.token();
                    literal_token_type(token.kind(), token.text(), true)
                }
                _ => None,
            },
            Expr::String(string) => string_literal_type(string),
            Expr::Paren(paren) => self.literal_of(&paren.expr()?),
            _ => None,
        }
    }

    /// Reports `escaping` before a parameter of a callable type that is
    /// `ty`, which is not a callable.
    fn not_escaping(&mut self, escaping: &gcsl2_syntax::ast::EscapingType, ty: &Ty) {
        let Some(token) = escaping.escaping() else {
            return;
        };
        let at = Span::new(self.file, token.text_range());
        let mut diagnostic = Diagnostic::error("only a callable parameter can be `escaping`", at);
        // The fix removes the space after it too.
        let mut removed = at;
        if let Some(inner) = escaping.inner() {
            diagnostic = diagnostic.with_label(
                self.span(inner.syntax()),
                format!("this parameter is `{ty}`"),
            );
            removed = Span::new(
                self.file,
                TextRange::new(at.range.start(), inner.syntax().text_range().start()),
            );
        }
        self.report(diagnostic.with_suggestion("remove `escaping`", removed, ""));
    }

    /// The type `expr` names; `None` if it names none, which is reported
    /// if `report` is set. A written type is kept as written: a union is
    /// not simplified.
    pub(crate) fn type_expr(&mut self, expr: &TypeExpr, report: bool) -> Option<Ty> {
        const COST: usize = 14;
        if !self.nest(COST, expr.syntax()) {
            return None;
        }
        let ty = self.type_expr_nested(expr, report);
        self.depth -= COST;
        ty
    }

    fn type_expr_nested(&mut self, expr: &TypeExpr, report: bool) -> Option<Ty> {
        match expr {
            TypeExpr::Name(name) => self.type_name(name, report),
            TypeExpr::Union(union) => {
                let members: Vec<Option<Ty>> = union
                    .members()
                    .map(|member| self.type_expr(&member, report))
                    .collect();
                let members: Option<Vec<Ty>> = members.into_iter().collect();
                Some(Ty::written_union(members?))
            }
            TypeExpr::Optional(optional) => {
                let inner = self.type_expr(&optional.inner()?, report)?;
                Some(Ty::written_union([inner, Ty::None]))
            }
            TypeExpr::Paren(paren) => {
                let items = paren.items();
                if let [only] = &items[..] {
                    return self.type_expr(only, report);
                }
                if report {
                    self.report(
                        Diagnostic::error(
                            "parentheses around a type hold one type",
                            self.span(paren.syntax()),
                        )
                        .with_help(
                            "for a callable type, give the result after `:`, as in `(Int, Int): Int`",
                        ),
                    );
                }
                None
            }
            TypeExpr::Tuple(tuple) => {
                let items: Vec<Option<Ty>> = tuple
                    .items()
                    .iter()
                    .map(|item| self.type_expr(item, report))
                    .collect();
                let items: Option<Vec<Ty>> = items.into_iter().collect();
                Some(Ty::Tuple(items?.into()))
            }
            TypeExpr::Generic(generic) => {
                let span = self.span(generic.syntax());
                match generic.name() {
                    Some(name) => self.applied_type(&name, &generic.args(), span, report),
                    None => self.applied_path_type(&generic.path()?, &generic.args(), span, report),
                }
            }
            TypeExpr::Object(object) => {
                let mut fields: Vec<(Arc<str>, Ty)> = Vec::new();
                let mut keyed: Vec<(Ty, Ty)> = Vec::new();
                let mut rests: Vec<(Ty, Ty)> = Vec::new();
                // Where each field listed is written, if facts are kept.
                let mut written: Vec<(Arc<str>, Arc<[crate::facts::SymbolKey]>)> = Vec::new();
                let mut ok = true;
                // What spreads give, which the fields listed after replace.
                let mut spread = Ty::empty_object();
                for item in object.items() {
                    let field = match item {
                        gcsl2_syntax::ast::ObjectTypeItem::Field(field) => field,
                        gcsl2_syntax::ast::ObjectTypeItem::Rest(rest) => {
                            let (Some(key_expr), Some(value_expr)) = (rest.key(), rest.ty()) else {
                                ok = false;
                                continue;
                            };
                            let key = self.type_expr(&key_expr, report);
                            let value = self.type_expr(&value_expr, report);
                            let (Some(key), Some(value)) = (key, value) else {
                                ok = false;
                                continue;
                            };
                            // A key is a value that can be compared; `Any`
                            // takes every key. A type parameter taken as a
                            // key type is given only types of keys, which
                            // each call checks.
                            for member in key.members().iter() {
                                if let Ty::Var(var) = member {
                                    var.set_keyed();
                                }
                            }
                            if key != Ty::Any
                                && let Some(member) = crate::keys::not_a_key(&key)
                            {
                                if report {
                                    self.report(Diagnostic::error(
                                        format!(
                                            "a key is a value that can be compared, not {}",
                                            member.with_article()
                                        ),
                                        self.span(key_expr.syntax()),
                                    ));
                                }
                                ok = false;
                                continue;
                            }
                            // Keys that are all literals are exactly those
                            // keys: `{ ["debug" | "release"]: Flags }` has
                            // both fields.
                            let members = key.members();
                            let literals = !members.is_empty()
                                && members
                                    .iter()
                                    .all(|member| matches!(member, Ty::Literal(_) | Ty::None));
                            // `[80]?: String` makes each field optional.
                            if !literals || rest.is_optional() {
                                rests.push((key, value));
                                continue;
                            }
                            for member in members.iter() {
                                match member {
                                    Ty::Literal(Literal::String(name)) => {
                                        if fields.iter().any(|(field, _)| field == name) {
                                            if report {
                                                self.report(Diagnostic::error(
                                                    format!(
                                                        "this type lists the field {} twice",
                                                        quoted(name)
                                                    ),
                                                    self.span(key_expr.syntax()),
                                                ));
                                            }
                                            ok = false;
                                            continue;
                                        }
                                        fields.push((name.clone(), value.clone()));
                                    }
                                    other => {
                                        if keyed.iter().any(|(listed, _)| listed == other) {
                                            if report {
                                                self.report(Diagnostic::error(
                                                    format!("this type lists the field `[{other}]` twice"),
                                                    self.span(key_expr.syntax()),
                                                ));
                                            }
                                            ok = false;
                                            continue;
                                        }
                                        keyed.push((other.clone(), value.clone()));
                                    }
                                }
                            }
                            continue;
                        }
                        gcsl2_syntax::ast::ObjectTypeItem::Spread(item) => {
                            let Some(written) = item.ty() else {
                                ok = false;
                                continue;
                            };
                            let Some(ty) = self.type_expr(&written, report) else {
                                ok = false;
                                continue;
                            };
                            let given = match ty.unfold() {
                                Ty::Var(var) => {
                                    var.set_spread();
                                    Ty::Object(Arc::new(ObjectTy::spreading(
                                        vec![ty.clone()],
                                        Vec::new(),
                                    )))
                                }
                                _ => ty.clone(),
                            };
                            let base = crate::ty::spread_into(
                                &spread,
                                &Ty::Object(Arc::new(ObjectTy::keyed(
                                    Vec::new(),
                                    std::mem::take(&mut fields),
                                    std::mem::take(&mut keyed),
                                    std::mem::take(&mut rests),
                                ))),
                            );
                            spread = crate::ty::spread_into(&base, &given);
                            if spread == Ty::Error || !spread.is_object() {
                                if report && ty != Ty::Error {
                                    self.report(
                                        Diagnostic::error(
                                            format!(
                                                "`...` in an object type takes an object type or a type parameter, not `{ty}`"
                                            ),
                                            self.span(written.syntax()),
                                        ),
                                    );
                                }
                                ok = false;
                                spread = Ty::empty_object();
                            }
                            continue;
                        }
                    };
                    let (Some(name), Some(ty)) = (field.name(), field.ty()) else {
                        ok = false;
                        continue;
                    };
                    let Some(text) = name.text() else {
                        ok = false;
                        continue;
                    };
                    let Some(ty) = self.type_expr(&ty, report) else {
                        ok = false;
                        continue;
                    };
                    let literal = Ty::Literal(Literal::String(text.as_str().into()));
                    if fields.iter().any(|(field, _)| **field == *text)
                        || rests.iter().any(|(key, _)| *key == literal)
                    {
                        if report {
                            self.report(Diagnostic::error(
                                format!("this type lists the field {} twice", quoted(&text)),
                                self.span(name.syntax()),
                            ));
                        }
                        ok = false;
                        continue;
                    }
                    let text: Arc<str> = text.into();
                    if self.recorder.is_some() {
                        let span = self.span(name.syntax());
                        let key = self.note_written_field(span, &text, &ty);
                        written.push((text.clone(), Arc::from([key])));
                    }
                    // A field that may be absent is a type for the one
                    // field with its name.
                    if field.is_optional() {
                        rests.push((literal, ty));
                        continue;
                    }
                    fields.push((text, ty));
                }
                let origins = self.recorder.is_some().then(|| written.into());
                let listed = Ty::Object(Arc::new(
                    ObjectTy::keyed(Vec::new(), fields, keyed, rests).with_origins(origins),
                ));
                ok.then(|| crate::ty::spread_into(&spread, &listed))
            }
            TypeExpr::Callable(callable) => {
                // A callable parameter is call-only unless it is marked
                // `escaping`, as a definition's is.
                let params: Vec<Option<ParamTy>> = callable
                    .params()
                    .iter()
                    .map(|param| match param {
                        TypeExpr::Escaping(escaping) => {
                            let ty = self.type_expr(&escaping.inner()?, report)?;
                            if !matches!(ty, Ty::Function(_)) {
                                if report {
                                    self.not_escaping(escaping, &ty);
                                }
                                return None;
                            }
                            Some(ParamTy {
                                escaping: true,
                                ..ParamTy::positional(ty)
                            })
                        }
                        param => self.type_expr(param, report).map(ParamTy::positional),
                    })
                    .collect();
                let result = callable
                    .result()
                    .and_then(|result| self.type_expr(&result, report));
                let params: Option<Vec<ParamTy>> = params.into_iter().collect();
                let throws = self.throws_clause(callable.throws(), report);
                Some(Ty::Function(Arc::new(FnTy {
                    type_params: Vec::new(),
                    params: params?,
                    result: result?,
                    ordered: callable.is_ordered(),
                    throws: throws?,
                    thunk: false,
                })))
            }
            TypeExpr::Escaping(escaping) => {
                if report && let Some(token) = escaping.escaping() {
                    let at = Span::new(self.file, token.text_range());
                    let end = escaping
                        .inner()
                        .map_or(at.range.end(), |inner| inner.syntax().text_range().start());
                    let removed = Span::new(self.file, TextRange::new(at.range.start(), end));
                    self.report(
                        Diagnostic::error(
                            "only a parameter of a callable type can be `escaping`",
                            at,
                        )
                        .with_suggestion("remove `escaping`", removed, ""),
                    );
                }
                None
            }
            TypeExpr::Path(path) => self.path_type(path, report),
            TypeExpr::Typeof(typeof_type) => self.typeof_operand(&typeof_type.operand()?),
            TypeExpr::Literal(literal) => {
                if let Some(string) = literal.string() {
                    let ty = string_literal_type(&string);
                    if ty.is_none() && report && string.is_closed() {
                        // Check what is interpolated, so that the names in
                        // it count as used and its own errors are found.
                        for part in string.parts() {
                            if let gcsl2_syntax::ast::StringPart::Interpolation(part) = part
                                && let Some(expr) = part.expr()
                            {
                                self.expr(&expr);
                            }
                        }
                        self.report(Diagnostic::error(
                            "a string with interpolations is not a type",
                            self.span(string.syntax()),
                        ));
                    }
                    return ty;
                }
                let token = literal.token()?;
                if token.kind() == SyntaxKind::FloatNumber {
                    if report {
                        self.report(
                            Diagnostic::error(
                                "a float is not a type",
                                self.span(literal.syntax()),
                            )
                            .with_note(
                                "literal types are integers, strings, `true`, `false` and `none`",
                            ),
                        );
                    }
                    return None;
                }
                literal_token_type(token.kind(), token.text(), literal.is_negated())
            }
        }
    }
}

/// The name `expr` reads, and the fields it then reads through, if it is
/// a name or a chain of `.` reads from one: `source.kind` is `source`, then
/// `kind`.
fn field_path(expr: &Expr) -> Option<(NameRef, Vec<String>)> {
    match expr {
        Expr::Name(name) => Some((name.clone(), Vec::new())),
        Expr::Paren(paren) => field_path(&paren.expr()?),
        Expr::Field(field) if field.question_dot().is_none() => {
            let (name, mut path) = field_path(&field.object()?)?;
            path.push(field.field()?.text()?);
            Some((name, path))
        }
        _ => None,
    }
}

/// `ty`, narrowed by narrowing the value at `path` in it with `narrow`:
/// with an empty path, the value itself. A member of a union whose field
/// is narrowed to nothing is dropped, so checking `source.kind == "git"`
/// keeps the members whose `kind` can be `"git"`.
fn narrow_path(ty: &Ty, path: &[String], narrow: &dyn Fn(&Ty) -> Ty) -> Ty {
    let Some((first, rest)) = path.split_first() else {
        return narrow(ty);
    };
    let all = ty.members();
    let members = all.iter().filter_map(|member| match member {
        Ty::Object(object) => {
            let Some((index, field)) = object.field(first) else {
                return Some(member.clone());
            };
            let narrowed = narrow_path(field, rest, narrow);
            if narrowed == Ty::Never {
                return None;
            }
            let mut fields = object.fields().to_vec();
            fields[index].1 = narrowed;
            Some(Ty::Object(Arc::new(object.with_fields(fields))))
        }
        other => Some(other.clone()),
    });
    Ty::union(members.collect::<Vec<_>>())
}

/// Written members stop at traits even when they are aliases. When
/// testing for any mark, one visit per shared alias suffices. Keep every
/// occurrence when emitting the runtime tests that go into code identity.
fn written_members(ty: &Ty, testing: bool) -> impl Iterator<Item = &Ty> {
    let mut pending = vec![ty];
    let mut seen = std::collections::HashSet::new();
    std::iter::from_fn(move || {
        while let Some(ty) = pending.pop() {
            match ty {
                Ty::Union(inner) => pending.extend(inner.iter().rev()),
                Ty::Named(named) if named.def.is_alias() && !named.def.is_trait() => {
                    if !testing
                        || crate::ty::SharedType::for_conversion(ty)
                            .is_none_or(|key| seen.insert(key))
                    {
                        pending.push(named.payload());
                    }
                }
                other => return Some(other),
            }
        }
        None
    })
}

/// The literal type a token of `kind` and `text` stands for, negated if
/// `negated` and a number.
fn literal_token_type(kind: SyntaxKind, text: &str, negated: bool) -> Option<Ty> {
    Some(match kind {
        SyntaxKind::TrueKw if !negated => Ty::Literal(Literal::Bool(true)),
        SyntaxKind::FalseKw if !negated => Ty::Literal(Literal::Bool(false)),
        SyntaxKind::NoneKw if !negated => Ty::None,
        SyntaxKind::IntNumber => {
            let Ok(Number::Int { radix, digits }) = parse_number(text) else {
                return None;
            };
            let value = Int::from_digits(&digits, radix).ok()?;
            Ty::Literal(Literal::Int(if negated { value.neg() } else { value }))
        }
        _ => return None,
    })
}

/// The literal type of a string without interpolations.
pub(crate) fn string_literal_type(string: &gcsl2_syntax::ast::StringExpr) -> Option<Ty> {
    if !string.is_closed() || string.tag().is_some_and(|tag| tag.text() != "r") {
        return None;
    }
    let parts: Vec<_> = string.parts().collect();
    let mut pieces = Vec::new();
    for part in &parts {
        match part {
            gcsl2_syntax::ast::StringPart::Text(token) => pieces.push(Piece::Text(token.text())),
            gcsl2_syntax::ast::StringPart::Interpolation(_) => return None,
        }
    }
    let text: String = cook(&pieces, string.is_raw())
        .into_iter()
        .map(|piece| match piece {
            Cooked::Text(text) => text,
            Cooked::Interpolation => unreachable!("there are none"),
        })
        .collect();
    Some(Ty::Literal(Literal::String(text.into())))
}
