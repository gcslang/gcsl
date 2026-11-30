//! Checking `match`.

use gcsl2_diagnostics::Diagnostic;
use gcsl2_runtime::ir::{NodeKind, TypeTest};
use gcsl2_syntax::ast::{Expr, MatchArm, MatchExpr};

use crate::flow::Branch;
use crate::{Checker, Ty, Typed};

impl Checker {
    /// `match x { T => … }`. Each arm takes the values of its type that no
    /// arm above it took, and the matched value, if it is a name, is
    /// narrowed to them inside the arm. Every value must be taken by some
    /// arm.
    pub(crate) fn match_expr(&mut self, expr: &MatchExpr) -> Typed {
        let span = self.span(expr.syntax());
        let scrutinee_expr = expr.scrutinee();
        let scrutinee = scrutinee_expr
            .as_ref()
            .map_or(Typed::ERROR, |scrutinee| self.expr(scrutinee));
        let name = match &scrutinee_expr {
            Some(Expr::Name(name)) => self.binding_of(name),
            _ => None,
        };
        let slot = scrutinee.node.map(|node| self.slot(node));

        let mut remaining = scrutinee.ty.clone();
        let mut tests: Vec<Option<Vec<TypeTest>>> = Vec::new();
        let mut branches: Vec<Branch<Typed>> = Vec::new();
        let mut ok = true;
        let mut has_else = false;
        for arm in expr.arms() {
            let (pattern, test) = if arm.else_token().is_some() {
                has_else = true;
                (Some(remaining.clone()), None)
            } else {
                let pattern = arm
                    .pattern()
                    .and_then(|pattern| self.type_expr(&pattern, true));
                let test = pattern.as_ref().map(Ty::tests);
                (pattern, test)
            };
            let Some(pattern) = pattern else {
                ok = false;
                // Check the arm's value anyway, for its own errors.
                let branch = self.branch(&[], |this| arm_value(this, &arm));
                branches.push(branch);
                tests.push(None);
                continue;
            };
            let matched = remaining.intersect(&pattern);
            if matched == Ty::Never && remaining != Ty::Error {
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
                self.report(
                    Diagnostic::warning("this arm never runs", pattern_span)
                        .with_primary_label(label),
                );
            }
            let facts: Vec<_> = name.map(|id| (id, matched.clone())).into_iter().collect();
            let branch = self.branch(&facts, |this| arm_value(this, &arm));
            branches.push(branch);
            tests.push(test);
            remaining = remaining.subtract(&pattern);
        }

        if ok && !has_else && remaining != Ty::Never && remaining != Ty::Error {
            let scrutinee_span = scrutinee_expr
                .as_ref()
                .map_or(span, |scrutinee| self.span(scrutinee.syntax()));
            self.report(
                Diagnostic::error("this `match` does not handle every value", scrutinee_span)
                    .with_primary_label(format!("this can also be `{remaining}`"))
                    .with_help("add an arm for what is missing, or an `else` arm"),
            );
            ok = false;
        }

        let diverges: Vec<bool> = branches.iter().map(|branch| branch.diverges).collect();
        let ends: Vec<&[_]> = branches.iter().map(|branch| &branch.ends[..]).collect();
        let merge_tests = tests.clone();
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
            })
        });
        if !diverges.is_empty() && diverges.iter().all(|diverges| *diverges) {
            self.diverging = true;
        }

        let ty = Ty::union(
            branches
                .iter()
                .filter(|branch| !branch.diverges)
                .map(|branch| branch.value.ty.clone()),
        );
        let arms: Option<Vec<_>> = branches.iter().map(|branch| branch.value.node).collect();
        let (true, Some(slot), Some(arms)) = (ok, slot, arms) else {
            return Typed { node: None, ty };
        };
        let scrutinee = self.load(slot, span);
        let node = self.add(
            NodeKind::Match {
                scrutinee,
                tests,
                arms,
            },
            span,
        );
        Typed::new(node, ty)
    }
}

/// Checks an arm's value, if it has one. An assignment in its place has
/// been reported, but is checked, so that the binding counts as changed.
fn arm_value(checker: &mut Checker, arm: &MatchArm) -> Typed {
    if let Some(assignment) = arm.assignment() {
        checker.assignment(&assignment);
        return Typed::ERROR;
    }
    arm.body().map_or(Typed::ERROR, |body| checker.expr(&body))
}
