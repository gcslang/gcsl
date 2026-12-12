//! `assert`, and explaining a condition by its parts.
//!
//! `assert condition` throws `Error::Assertion` if the condition is false.
//! The error carries the condition as written and the value of each of its
//! parts: the operands of its outermost operator, and the names inside
//! them. Its message is a report of them, made while the program runs:
//! see [`ReportNode`].
//!
//! The parts are found by [`condition_parts`], from the condition's syntax
//! alone, and are checked a second time where the condition is false, so
//! that the report is computed only then. Unordered code gives the same
//! value each time, so this shows the values the condition saw. A part is
//! checked again rather than shared with the condition so that what the
//! condition narrows, as in `x != none and x > 0`, narrows it in the same
//! way. `inspect.explain` uses the same syntax but keeps the actual
//! operands of the thunk, so even a host call happens just once.
//!
//! [`ReportNode`]: gcsl2_runtime::ir::ReportNode

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use gcsl2_diagnostics::{Diagnostic, Span};
use gcsl2_runtime::ir::{
    BodyId, FieldSource, ListNode, ListSource, NodeId, NodeKind, ObjectNode, ReportNode, Slot,
};
use gcsl2_runtime::{Shape, Value};
use gcsl2_syntax::ast::{Arg, AssertExpr, CompareOp, Expr, Stmt};
use gcsl2_syntax::{SyntaxKind, SyntaxNode};

use crate::function::unparenthesized;
use crate::{Checker, SlotAt, Ty, Typed};

/// The parts of a condition a report shows, in order: the operands of its
/// outermost operator, then the names inside them that are not operands
/// themselves, each once. Also whether the condition compares its first
/// two parts for equality.
pub(crate) fn condition_parts(condition: &Expr) -> (Vec<Expr>, bool) {
    let condition = unparenthesized(condition);
    let mut compares = false;
    let operands: Vec<Expr> = match &condition {
        Expr::Comparison(comparison) => {
            let ops: Vec<CompareOp> = comparison.operators().map(|(op, _)| op).collect();
            compares = matches!(ops[..], [CompareOp::Eq | CompareOp::Ne]);
            comparison.operands().collect()
        }
        Expr::Binary(binary) => {
            let (first, steps) = binary.chain();
            first
                .into_iter()
                .chain(steps.into_iter().filter_map(|(_, _, operand)| operand))
                .collect()
        }
        Expr::Prefix(prefix) => prefix.operand().into_iter().collect(),
        Expr::Is(is) => is.operand().into_iter().collect(),
        Expr::Field(field) => field.object().into_iter().collect(),
        Expr::Call(call) => call
            .args()
            .map(|list| {
                list.args()
                    .filter_map(|arg| match arg {
                        Arg::Positional(expr) => Some(expr),
                        Arg::Named(named) => named.value(),
                        Arg::Spread(_) => None,
                    })
                    .collect()
            })
            .unwrap_or_default(),
        _ => Vec::new(),
    };
    let mut parts = operands.clone();
    let mut seen: HashSet<String> = operands
        .iter()
        .map(|operand| operand.syntax().text().to_string())
        .collect();
    for operand in &operands {
        for name in names_in(operand.syntax()) {
            let text = name.syntax().text().to_string();
            if seen.insert(text) {
                parts.push(name);
            }
        }
    }
    (parts, compares)
}

/// Parts in source order. A trial can forget the slots it found without
/// reconstructing the syntax. The same source in another body (for
/// instance another lambda specialization) cannot supply a part.
pub(crate) struct Parts {
    body: BodyId,
    positions: HashMap<Span, usize>,
    pub(crate) found: Vec<(usize, Span, Slot)>,
}

impl Checker<'_> {
    /// Make the terms of a single expression available to an explanation.
    /// Binding each term once makes explaining the result an observation
    /// of the same call, including its lazy and short-circuited operands.
    pub(crate) fn explainable(&mut self, expr: &Expr) -> (Typed, Span, Vec<(Span, Slot)>) {
        let single = match expr {
            Expr::Block(block) => {
                let mut statements = block.statements();
                match (statements.next(), statements.next()) {
                    (Some(Stmt::Expr(stmt)), None) => stmt.expr(),
                    _ => None,
                }
            }
            _ => Some(expr.clone()),
        };
        let Some(single) = single else {
            return (self.expr(expr), self.span(expr.syntax()), Vec::new());
        };
        let source = self.span(single.syntax());
        let (parts, _) = condition_parts(&single);
        if parts.is_empty() {
            return (self.expr(expr), source, Vec::new());
        }
        let positions = parts
            .iter()
            .enumerate()
            .map(|(index, part)| (self.span(part.syntax()), index))
            .collect();
        let outer = self.explaining.replace(Box::new(Parts {
            body: self.builder.current_body(),
            positions,
            found: Vec::new(),
        }));
        let result = self.expr(expr);
        let mut parts = std::mem::replace(&mut self.explaining, outer)
            .expect("recording parts")
            .found;
        parts.sort_by_key(|(index, _, _)| *index);
        parts.dedup_by_key(|(index, _, _)| *index);
        (
            result,
            source,
            parts
                .into_iter()
                .map(|(_, span, slot)| (span, slot))
                .collect(),
        )
    }

    pub(crate) fn note_part(&mut self, expr: &Expr, typed: &mut Typed) {
        let Some(node) = typed.node else { return };
        let span = self.span(expr.syntax());
        let Some(parts) = &mut self.explaining else {
            return;
        };
        if parts.body != self.builder.current_body() || self.call_only_ok == Some(span.range) {
            return;
        }
        let Some(&index) = parts.positions.get(&span) else {
            return;
        };
        let slot = self.builder.slot(node);
        parts.found.push((index, span, slot));
        typed.node = Some(self.add(
            NodeKind::Load(gcsl2_runtime::ir::SlotRef::local(slot)),
            span,
        ));
    }
}

/// The names read as values in `node`, in order: not the names of fields
/// after a dot, of callees, or in types, and none inside a lambda, whose
/// parameters are its own.
fn names_in(node: &SyntaxNode) -> Vec<Expr> {
    let mut names = Vec::new();
    let mut stack = vec![node.clone()];
    while let Some(node) = stack.pop() {
        if node.kind() == SyntaxKind::LambdaExpr {
            continue;
        }
        if node.kind() == SyntaxKind::NameRef && is_value_name(&node) {
            names.extend(Expr::cast(node.clone()));
            continue;
        }
        // In reverse, so that they come out in order.
        let children: Vec<SyntaxNode> = node.children().collect();
        stack.extend(children.into_iter().rev());
    }
    names
}

/// Whether `name`, a name, is read as a value where it is.
fn is_value_name(name: &SyntaxNode) -> bool {
    let Some(parent) = name.parent() else {
        return true;
    };
    let first_child = parent.children().next().as_ref() == Some(name);
    match parent.kind() {
        // `object.field`: only the object.
        SyntaxKind::FieldExpr | SyntaxKind::IsExpr => first_child,
        SyntaxKind::CallExpr => false,
        SyntaxKind::UnionType
        | SyntaxKind::OptionalType
        | SyntaxKind::GenericType
        | SyntaxKind::GenericExpr
        | SyntaxKind::TupleType
        | SyntaxKind::ObjectType
        | SyntaxKind::ObjectTypeField
        | SyntaxKind::CallableType
        | SyntaxKind::TypeList
        | SyntaxKind::Path
        | SyntaxKind::ConstructExpr => false,
        _ => true,
    }
}

impl Checker<'_> {
    /// `assert condition`, perhaps with a message, or an error to throw in
    /// place of `Error::Assertion`, after a comma.
    pub(crate) fn assert_expr(&mut self, expr: &AssertExpr) -> Typed {
        self.guard_facts = None;
        let span = self.span(expr.syntax());
        let Some(condition_expr) = expr.condition() else {
            return Typed::ERROR;
        };
        let condition_span = self.span(condition_expr.syntax());
        let condition = self.expr(&condition_expr);
        let facts = self.facts(&condition_expr);
        // A message is computed only if the condition is false.
        let message = expr.message().map(|message| {
            let span = self.span(message.syntax());
            (span, self.lazily(false, span, |this| this.expr(&message)))
        });
        let ok = match &condition.ty {
            Ty::Error | Ty::Never => false,
            ty if ty.is_bool() => true,
            ty => {
                self.report(
                    Diagnostic::error(
                        format!("`assert` checks a `Bool`, not {}", ty.with_article()),
                        condition_span,
                    )
                    .with_primary_label(format!("this is {}", ty.with_article())),
                );
                false
            }
        };
        let error_ty = self.error_ty();
        // A message is a `String` added to the report, or an error thrown
        // in place of `Error::Assertion`.
        let thrown_instead = match &message {
            Some((message_span, typed)) => match &error_ty {
                _ if typed.ty == Ty::Error => return Typed::ERROR,
                Some(error) if typed.ty.fits(error) && typed.ty != Ty::Never => {
                    self.report_implicit_conflicts(&typed.ty, *message_span);
                    self.throws(&typed.ty);
                    Some(typed.node)
                }
                _ if typed.ty.fits(&Ty::String) => None,
                _ => {
                    self.report(
                        Diagnostic::error(
                            format!(
                                "after `assert`'s comma comes a message or an error, not {}",
                                typed.ty.with_article()
                            ),
                            *message_span,
                        )
                        .with_help("write a message, as in `assert x > 0, \"x must be positive\"`, or an error, as in `assert x > 0, Error::BadX{ x = x }`"),
                    );
                    return Typed::ERROR;
                }
            },
            None => None,
        };
        let (Some(condition_node), true, Some(_)) = (condition.node, ok, error_ty) else {
            return Typed::ERROR;
        };
        // Where the condition is false, what made it false holds.
        let narrowings = self.flow.narrowings.len();
        self.assume(&facts.when_false);
        let error = match thrown_instead {
            Some(node) => node,
            None => {
                let detail = message.and_then(|(_, typed)| typed.node);
                self.assertion(&condition_expr, detail, span)
            }
        };
        self.flow.narrowings.truncate(narrowings);
        let (Some(error), true) = (error, ok) else {
            return Typed::ERROR;
        };
        let throw = self.add(NodeKind::Throw(error, None), span);
        let fine = self.empty_object(span);
        let node = self.add(
            NodeKind::If {
                condition: condition_node,
                branches: [fine.node.expect("an object has a node"), throw],
            },
            span,
        );
        // After it, what made it true holds, once it has run, which it has
        // if it is a guard: see `block`.
        self.guard_facts = Some(facts.when_true.clone());
        Typed::new(node, Ty::empty_object())
    }

    /// The `Error::Assertion` of `condition`, a condition that is false,
    /// with `detail`, the message written for it, if any: its text, its
    /// parts, each with its text and value, and the report. `None` if the
    /// prelude has no `Error::Assertion`.
    fn assertion(
        &mut self,
        condition: &Expr,
        detail: Option<NodeId>,
        span: Span,
    ) -> Option<NodeId> {
        let Some(Ty::Named(member)) = self.prelude_member_ty("Assertion") else {
            return None;
        };
        self.throws(&Ty::Named(member.clone()));
        let (parts, compares) = condition_parts(condition);
        // Each part is checked again, without reporting what checking it
        // the first time reported already. A part with ordered code in it
        // is left out: computing it again would run that code again.
        let reported = self.diagnostics.len();
        let mut checked: Vec<(Arc<str>, SlotAt)> = Vec::new();
        for part in &parts {
            let (typed, ordered) = self.unevaluated(|this| this.expr(part));
            if ordered {
                continue;
            }
            if let Some(node) = typed.node {
                let text: Arc<str> = part.syntax().text().to_string().into();
                checked.push((text, self.slot(node)));
            }
        }
        self.forget_diagnostics(reported);
        let condition_text: Arc<str> = condition.syntax().text().to_string().into();
        let text = |this: &mut Self, text: &Arc<str>| {
            let node = this.add(NodeKind::Const(Value::String(text.clone())), span);
            this.slot(node)
        };
        // The parts, as a list of `{ text; value }`.
        let items: Vec<ListSource> = checked
            .iter()
            .map(|(part, slot)| {
                let text = text(self, part);
                let object = self.object_of(&[("text", text), ("value", *slot)], span);
                let object = self.slot(object);
                ListSource::Slot(self.slot_ref(object))
            })
            .collect();
        let list = self.add(
            NodeKind::List(ListNode {
                spreads: Vec::new(),
                items,
            }),
            span,
        );
        let list = self.slot(list);
        // The report, from the parts' debug forms.
        let shown: Vec<NodeId> = checked
            .iter()
            .map(|(_, slot)| {
                let load = self.load(*slot, span);
                let kind = match self.show_by(span) {
                    Some(by) => NodeKind::ShowBy { value: load, by },
                    None => NodeKind::Builtin(gcsl2_runtime::Builtin::DebugString, load),
                };
                self.add(kind, span)
            })
            .collect();
        let detail_slot = detail.map(|node| self.slot(node));
        let message = detail_slot.map(|slot| self.load(slot, span));
        let report = self.add(
            NodeKind::Report(Box::new(ReportNode {
                condition: condition_text.clone(),
                texts: checked.iter().map(|(text, _)| text.clone()).collect(),
                shown,
                compares,
                message,
            })),
            span,
        );
        let report = self.slot(report);
        let condition_slot = text(self, &condition_text);
        let detail = match detail_slot {
            Some(slot) => slot,
            None => {
                let none = self.add(NodeKind::Const(Value::None), span);
                self.slot(none)
            }
        };
        let payload = self.object_of(
            &[
                ("condition", condition_slot),
                ("parts", list),
                ("detail", detail),
                ("report", report),
            ],
            span,
        );
        Some(self.add(
            NodeKind::Mark(payload, Arc::new(self.runtime_mark(&member))),
            span,
        ))
    }

    /// An object of `fields`, each named and held in a slot, in order.
    pub(crate) fn object_of(&mut self, fields: &[(&str, SlotAt)], span: Span) -> NodeId {
        let names: Vec<gcsl2_runtime::FieldName> = fields
            .iter()
            .map(|(name, _)| crate::ty::field_name(&Arc::from(*name)))
            .collect();
        let sources = fields
            .iter()
            .map(|(_, slot)| FieldSource::Slot(self.slot_ref(*slot)))
            .collect();
        self.add(
            NodeKind::Object(ObjectNode {
                keys: Box::default(),
                dynamic: Vec::new(),
                shape: Arc::new(Shape::new(names)),
                spreads: Vec::new(),
                fields: sources,
                definitions: None,
            }),
            span,
        )
    }
}
