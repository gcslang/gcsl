//! Each branch has its own scope and step sequence, but reads the same
//! enclosing values. Only the join appears on the surrounding main line.

use super::{Arc, Checker, Diagnostic, Expr, HashMap, NodeKind, ObjectTy, Span, Stmt, Ty, Typed};
use crate::function::{Callable, unparenthesized};
use gcsl2_syntax::ast::{BlockExpr, ParallelExpr};

#[derive(Default)]
struct Branches {
    results: HashMap<Arc<str>, Span>,
    pending: Vec<(Option<Arc<str>>, Stmt)>,
    invalid: bool,
}

impl Checker<'_> {
    pub(crate) fn parallel_expr(&mut self, expr: &ParallelExpr) -> Typed {
        let span = self.span(expr.syntax());
        let Some(block) = expr.block() else {
            return Typed::ERROR;
        };
        let keyword = expr
            .keyword()
            .map_or(span, |t| Span::new(span.file, t.text_range()));
        self.ordered_at(keyword);
        if self.recorder.is_some() {
            self.note_parallel_evaluation(span, keyword);
        }
        let branches = self.parallel_branches(&block);
        self.join_parallel(branches, span)
    }

    /// A reference that resolves to a binding outside the block always
    /// reads that binding, even if a branch gives a result of the same name.
    fn parallel_branches(&mut self, block: &BlockExpr) -> Branches {
        let mut branches = Branches::default();
        for statement in block.statements() {
            let at = self.span(statement.syntax());
            if statement.properties().next().is_none() {
                match &statement {
                    Stmt::Binding(binding)
                        if binding.let_token().is_none()
                            && binding.mut_token().is_none()
                            && binding.prefix().is_none()
                            && let Some(name) = binding.name()
                            && let Some(text) = name.text() =>
                    {
                        let text: Arc<str> = text.into();
                        let at = self.span(name.syntax());
                        if let Some(first) = branches.results.get(&text) {
                            self.report(self.declared_twice("the result", &text, at, *first));
                            branches.invalid = true;
                        } else {
                            branches.results.insert(text.clone(), at);
                            branches.pending.push((Some(text), statement));
                        }
                        continue;
                    }
                    Stmt::Expr(stmt)
                        if stmt.expr().is_some_and(|expr| {
                            matches!(unparenthesized(&expr), Expr::Call(_))
                        }) =>
                    {
                        branches.pending.push((None, statement));
                        continue;
                    }
                    _ => {}
                }
            }
            self.report(
                Diagnostic::error(
                    "a `parallel` branch must give a named result or call a function",
                    at,
                )
                .with_help("write `name = value` to keep a result or `f()` to run a call"),
            );
            branches.invalid = true;
        }
        branches
    }

    fn join_parallel(&mut self, branches: Branches, span: Span) -> Typed {
        let Branches {
            results,
            pending,
            mut invalid,
        } = branches;
        let scope = self.scopes.scopes.len();
        let mut barrier = Callable::barrier(scope, false);
        barrier.parallel = Some(Arc::new(results));
        self.callables.push(barrier);
        let loops = std::mem::take(&mut self.flow.loops);
        let mut names = Vec::with_capacity(pending.len());
        let mut branches = Vec::with_capacity(pending.len());
        let mut fields = Vec::new();
        let mut origins = self.recorder.as_ref().map(|_| Vec::new());
        let mut never = false;
        for (name, statement) in pending {
            let at = self.span(statement.syntax());
            self.scopes.push();
            let branch = self.branch(&[], |this| {
                this.lazily(false, at, |this| match &statement {
                    Stmt::Binding(binding) => {
                        // Use the ordinary annotation, conversion, and field
                        // recording rules. The branch scope goes away before
                        // checking the next branch.
                        this.binding(binding);
                        let Some(id) = this.scopes.current().fields.first().and_then(|f| f.binding)
                        else {
                            return Typed::ERROR;
                        };
                        let info = &this.scopes.bindings[id.0];
                        if let Some(origins) = &mut origins {
                            origins.push((info.name.clone(), Arc::from([this.binding_key(id)])));
                        }
                        let current = &info.current;
                        let ty = current.ty.clone();
                        fields.push((info.name.clone(), ty.clone()));
                        let slot = current.slot;
                        Typed {
                            node: slot.map(|s| this.load(s, at)),
                            ty,
                        }
                    }
                    Stmt::Expr(stmt) => stmt.expr().map_or(Typed::ERROR, |call| this.expr(&call)),
                    _ => unreachable!("checked parallel branch"),
                })
            });
            self.pop_scope();
            if !branch.ends.is_empty() {
                self.report(Diagnostic::error(
                    "a `parallel` branch cannot change outside bindings",
                    at,
                ));
                invalid = true;
            }
            let value = branch.value;
            never |= value.ty == Ty::Never;
            if let Some(node) = value.node {
                let slot = self.slot(node);
                branches.push(self.load(slot, at));
                names.push(name);
            } else {
                invalid = true;
            }
        }
        self.flow.loops = loops;
        self.callables.pop();
        let ty = if never {
            Ty::Never
        } else {
            Ty::Object(Arc::new(
                ObjectTy::new(fields).with_origins(origins.map(Into::into)),
            ))
        };
        if invalid {
            return Typed { node: None, ty };
        }
        let node = self.add(NodeKind::Parallel { names, branches }, span);
        self.step(Typed::new(node, ty), span)
    }
}
