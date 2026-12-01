//! Checking lists, ranges, indexes, slices and `in`.

use std::sync::Arc;

use gcsl2_diagnostics::{Diagnostic, Span};
use gcsl2_runtime::Sequence;
use gcsl2_runtime::ir::{ContainsKind, JoinKind, ListNode, ListSource, NodeId, NodeKind, NumKind};
use gcsl2_syntax::ast::{BinaryOp, Expr, IndexExpr, ListExpr, ListItem, RangeExpr};

use crate::expr::{Operand, Operands};
use crate::{Checker, Ty, Typed};

impl Checker {
    /// `[a, b, ...rest]`. Each item gets a slot of its own, so that it is
    /// computed only if it is needed. The element type is the union of the
    /// items' types, widened: a list's items are many values of a kind.
    pub(crate) fn list(&mut self, list: &ListExpr) -> Typed {
        let span = self.span(list.syntax());
        let mut element_types = Vec::new();
        let mut spreads = Vec::new();
        let mut items = Vec::new();
        let mut ok = true;
        for item in list.items() {
            match item {
                ListItem::Expr(expr) => {
                    let typed = self.expr(&expr);
                    element_types.push(typed.ty.widen());
                    match typed.node {
                        Some(node) => {
                            let slot = self.slot(node);
                            items.push(ListSource::Slot(self.slot_ref(slot)));
                        }
                        None => ok = false,
                    }
                }
                ListItem::Spread(spread) => {
                    let Some(value) = spread.value() else {
                        ok = false;
                        continue;
                    };
                    let typed = self.expr(&value);
                    match typed.ty.widen() {
                        Ty::List(element) => element_types.push((*element).clone()),
                        Ty::Error => {
                            ok = false;
                            continue;
                        }
                        other => {
                            let value_span = self.span(value.syntax());
                            self.report(
                                Diagnostic::error(
                                    format!(
                                        "`...` in a list copies the items of a list, not of {}",
                                        other.with_article()
                                    ),
                                    value_span,
                                )
                                .with_primary_label(format!("this is {}", other.with_article())),
                            );
                            ok = false;
                            continue;
                        }
                    }
                    match typed.node {
                        Some(node) => {
                            let index =
                                u32::try_from(spreads.len()).expect("fewer than 2 ** 32 spreads");
                            items.push(ListSource::Spread(index));
                            spreads.push(node);
                        }
                        None => ok = false,
                    }
                }
            }
        }
        let ty = Ty::List(Arc::new(Ty::union(element_types)));
        if !ok {
            return Typed { node: None, ty };
        }
        Typed::new(
            self.add(NodeKind::List(ListNode { spreads, items }), span),
            ty,
        )
    }

    /// `a..b` or `a..=b`. Either end can be left out only in a slice, which
    /// the parser makes sure of.
    pub(crate) fn range(&mut self, range: &RangeExpr) -> Typed {
        let span = self.span(range.syntax());
        // Outer `None` for an end left out, inner `None` for one that is
        // wrong.
        let start = range.start().map(|start| self.range_end(&start));
        let end = range.end().map(|end| self.range_end(&end));
        let (Some(start), Some(end)) = (present(start), present(end)) else {
            return Typed {
                node: None,
                ty: Ty::Range,
            };
        };
        let node = self.add(
            NodeKind::Range {
                start,
                end,
                inclusive: range.is_inclusive(),
            },
            span,
        );
        Typed::new(node, Ty::Range)
    }

    /// An end of a range, which must be an integer. `None` if it is wrong,
    /// having reported it.
    fn range_end(&mut self, expr: &Expr) -> Option<NodeId> {
        let typed = self.expr(expr);
        if typed.ty == Ty::Error {
            return None;
        }
        if typed.ty.num_kind() != Some(NumKind::Int) {
            let span = self.span(expr.syntax());
            self.report(
                Diagnostic::error(
                    format!(
                        "a range's ends are integers, not {}",
                        typed.ty.with_article()
                    ),
                    span,
                )
                .with_primary_label(format!("this is {}", typed.ty.with_article())),
            );
            return None;
        }
        typed.node
    }

    /// `xs[i]`, or `xs[a..b]`, a slice.
    pub(crate) fn index(&mut self, expr: &IndexExpr) -> Typed {
        let span = self.span(expr.syntax());
        let base = expr.base().and_then(|base| self.operand(&base));
        let index_expr = expr.index();
        let index = index_expr
            .as_ref()
            .map_or(Typed::ERROR, |index| self.expr(index));
        let Some(base) = base else {
            return Typed::ERROR;
        };
        if base.ty == Ty::Never || index.ty == Ty::Never {
            let Some(index) = index.node else {
                return Typed::ERROR;
            };
            return self.diverge(&[base.node, index], span);
        }
        let (sequence, element) = match base.ty.widen() {
            Ty::List(element) => (Sequence::List, (*element).clone()),
            Ty::String => (Sequence::String, Ty::String),
            Ty::Error => return Typed::ERROR,
            Ty::Object(_) => {
                self.report(
                    Diagnostic::error("reading a field with `[…]` is not available yet", span)
                        .with_label(base.span, format!("this is {}", base.ty.with_article()))
                        .with_help("read a field by its name, with `.`"),
                );
                return Typed::ERROR;
            }
            other => {
                let diagnostic = Diagnostic::error(
                    format!(
                        "`[…]` reads from a list or a string, not {}",
                        other.with_article()
                    ),
                    span,
                )
                .with_label(base.span, format!("this is {}", other.with_article()));
                self.report(self.blame(diagnostic, &[base.span]));
                return Typed::ERROR;
            }
        };
        let (Some(index_node), Some(index_expr)) = (index.node, index_expr) else {
            return Typed::ERROR;
        };
        let (kind, ty) = match index.ty.widen() {
            Ty::Range => {
                let ty = match sequence {
                    Sequence::List => Ty::List(Arc::new(element)),
                    Sequence::String => Ty::String,
                };
                (NodeKind::Slice(sequence, base.node, index_node), ty)
            }
            ty if ty.num_kind() == Some(NumKind::Int) => {
                (NodeKind::Index(sequence, base.node, index_node), element)
            }
            other => {
                let index_span = self.span(index_expr.syntax());
                let diagnostic = Diagnostic::error(
                    format!(
                        "an index is an `Int`, or a range for a slice, not {}",
                        other.with_article()
                    ),
                    index_span,
                )
                .with_primary_label(format!("this is {}", other.with_article()));
                self.report(self.blame(diagnostic, &[index_span]));
                return Typed::ERROR;
            }
        };
        Typed::new(self.add(kind, span), ty)
    }

    /// `+` on two lists.
    pub(crate) fn join_lists(&mut self, operands: &Operands, span: Span) -> Option<Typed> {
        let (Ty::List(left), Ty::List(right)) =
            (operands.left.ty.widen(), operands.right.ty.widen())
        else {
            return None;
        };
        let ty = Ty::List(Arc::new(Ty::union([(*left).clone(), (*right).clone()])));
        let node = self.add(
            NodeKind::Join(JoinKind::List, operands.left.node, operands.right.node),
            span,
        );
        Some(Typed::new(node, ty))
    }

    /// `x in xs` or `x not in xs`.
    pub(crate) fn contains(&mut self, op: BinaryOp, operands: &Operands, span: Span) -> Typed {
        let (needle, haystack) = (&operands.left, &operands.right);
        let symbol = op.symbol();
        let kind = match haystack.ty.widen() {
            Ty::List(element) => {
                if !needle.ty.may_equal(&element) && *element != Ty::Never {
                    let diagnostic = Diagnostic::error(
                        format!(
                            "`{symbol}` cannot look for {} in a list of `{}`",
                            needle.ty.with_article(),
                            element
                        ),
                        needle.span,
                    )
                    .with_primary_label(format!("this is {}", needle.ty.with_article()))
                    .with_label(haystack.span, format!("this is `{}`", haystack.ty.widen()))
                    .with_note("an item of another type is never equal to it");
                    self.report(self.blame(diagnostic, &[needle.span, haystack.span]));
                    return Typed::ERROR;
                }
                if has_object(&needle.ty) && has_object(&element) {
                    self.report(
                        Diagnostic::error("objects cannot be compared yet", span)
                            .with_note("`in` compares the value with each item"),
                    );
                    return Typed::ERROR;
                }
                ContainsKind::Item
            }
            Ty::String => {
                if !needle.ty.is_string() {
                    self.wrong_needle(symbol, "a string", needle, haystack);
                    return Typed::ERROR;
                }
                ContainsKind::Substring
            }
            Ty::Object(_) => {
                if !needle.ty.is_string() {
                    self.wrong_needle(symbol, "an object", needle, haystack);
                    return Typed::ERROR;
                }
                ContainsKind::Key
            }
            Ty::Error => return Typed::ERROR,
            other => {
                let diagnostic = Diagnostic::error(
                    format!(
                        "`{symbol}` looks in a list, a string or an object, not {}",
                        other.with_article()
                    ),
                    haystack.span,
                )
                .with_primary_label(format!("this is {}", other.with_article()));
                self.report(self.blame(diagnostic, &[haystack.span]));
                return Typed::ERROR;
            }
        };
        let node = self.add(
            NodeKind::Contains {
                kind,
                negate: op == BinaryOp::NotIn,
                needle: needle.node,
                haystack: haystack.node,
            },
            span,
        );
        Typed::new(node, Ty::Bool)
    }

    /// Reports that `in` looked for `needle`, which is not a string, in
    /// `haystack`, which is `what`.
    fn wrong_needle(&mut self, symbol: &str, what: &str, needle: &Operand, haystack: &Operand) {
        let note = if what == "an object" {
            "an object's keys are names, which are strings"
        } else {
            "`in` looks for a string in a string"
        };
        let diagnostic = Diagnostic::error(
            format!(
                "`{symbol}` cannot look for {} in {what}",
                needle.ty.with_article()
            ),
            needle.span,
        )
        .with_primary_label(format!("this is {}", needle.ty.with_article()))
        .with_label(
            haystack.span,
            format!("this is {}", haystack.ty.with_article()),
        )
        .with_note(note);
        self.report(self.blame(diagnostic, &[needle.span, haystack.span]));
    }
}

/// `Some(None)` for an end left out, `Some(Some(node))` for one that is
/// right, and `None` for one that is wrong.
fn present(end: Option<Option<NodeId>>) -> Option<Option<NodeId>> {
    match end {
        None => Some(None),
        Some(node) => node.map(Some),
    }
}

/// Whether a value of type `ty` may be, or hold, an object, which cannot be
/// compared yet.
pub(crate) fn has_object(ty: &Ty) -> bool {
    ty.members().iter().any(|member| match member {
        Ty::Object(_) => true,
        Ty::List(element) => has_object(element),
        _ => false,
    })
}

/// Whether a value of type `ty` may be, or hold, a range, which cannot be
/// compared.
pub(crate) fn has_range(ty: &Ty) -> bool {
    ty.members().iter().any(|member| match member {
        Ty::Range => true,
        Ty::List(element) => has_range(element),
        _ => false,
    })
}
