//! Checking lists, ranges, indexes, slices and `in`.

use std::sync::Arc;

use gcsl2_diagnostics::{Diagnostic, Span};
use gcsl2_runtime::Sequence;
use gcsl2_runtime::ir::{ContainsKind, JoinKind, ListNode, ListSource, NodeId, NodeKind, NumKind};
use gcsl2_syntax::ast::{BinaryOp, Expr, IndexExpr, ListExpr, ListItem, RangeExpr};

use crate::expr::{Operand, Operands};
use crate::ty::Literal as LiteralTy;
use crate::{Checker, Ty, Typed};

impl Checker<'_> {
    /// `[a, b, ...rest]`. Each item gets a slot of its own, so that it is
    /// computed only if it is needed.
    ///
    /// A list literal has a tuple type, whose items keep their types: `[1,
    /// "a"]` is `[1, "a"]`. A spread of a tuple adds its items; a spread of
    /// a list of unknown length makes the whole a list of the union of
    /// every item's type.
    pub(crate) fn list(&mut self, list: &ListExpr) -> Typed {
        let span = self.span(list.syntax());
        // `None` once a spread of unknown length has been met.
        let mut tuple: Option<Vec<Ty>> = Some(Vec::new());
        let mut element_types = Vec::new();
        let mut spreads = Vec::new();
        let mut items = Vec::new();
        let mut ok = true;
        for item in list.items() {
            match item {
                ListItem::Expr(expr) => {
                    let typed = self.expr(&expr);
                    element_types.push(typed.ty.clone());
                    if let Some(tuple) = &mut tuple {
                        tuple.push(typed.ty);
                    }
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
                    let value_span = self.span(value.syntax());
                    let typed = self.spread_iterable(typed, value_span);
                    match (&typed.ty, typed.ty.as_list()) {
                        (Ty::Tuple(spread_items), _) => {
                            element_types.extend(spread_items.iter().cloned());
                            if let Some(tuple) = &mut tuple {
                                tuple.extend(spread_items.iter().cloned());
                            }
                        }
                        (_, Some(element)) => {
                            element_types.push(element);
                            tuple = None;
                        }
                        (Ty::Error, _) => {
                            ok = false;
                            continue;
                        }
                        (other, None) => {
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
        let ty = match tuple {
            Some(items) => Ty::Tuple(items.into()),
            None => Ty::List(Arc::new(Ty::union(element_types))),
        };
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

    /// What a spread of `typed`, at `span`, in a list copies: the value
    /// itself, if it is a list the language's own rules spread, or else,
    /// for a type of its own with its own `Iterable` and for any other type
    /// `Iterable` gives items to, the list of its items, which a call of
    /// the prelude's `collectItems` makes.
    fn spread_iterable(&mut self, typed: Typed, span: Span) -> Typed {
        let Some(node) = typed.node else {
            return typed;
        };
        if typed.ty == Ty::Error {
            return typed;
        }
        let through_trait = if typed.ty.as_list().is_some() {
            self.has_own_behavior(&typed.ty, "Iterable", "iterate")
        } else {
            self.behavior_found(&typed.ty, "Iterable", "iterate")
        };
        let Some(collect) = self.prelude.collect_items.filter(|_| through_trait) else {
            return typed;
        };
        let item = self.trait_argument("Iterable", &typed.ty, span);
        let Some(callee) = self.def_ref(collect, span).node else {
            return typed;
        };
        let slot = self.slot(node);
        let arg = self.slot_ref(slot);
        let call = self.add(
            NodeKind::Call {
                callee,
                args: vec![Some(arg)],
            },
            span,
        );
        self.mark_fails(call, true);
        Typed::new(call, Ty::List(Arc::new(item)))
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
        // A type of its own with its own `Index` takes over the brackets,
        // before the language's own rules for lists, strings and objects;
        // and a type those rules do not read from is read by its `Index`.
        let fixed = Self::fixed_behavior(&base.ty);
        if !fixed && let Some(node) = index.node {
            let reads = match (base.ty.as_list(), base.ty.operational().widen()) {
                (Some(_), _) | (None, Ty::String | Ty::Error) => false,
                (None, _) => !base.ty.is_object(),
            };
            let through_trait = if reads {
                self.behavior_applies_with(&base.ty, "Index", "at", true)
            } else {
                self.has_own_behavior(&base.ty, "Index", "at")
            };
            let key = Operand {
                node,
                ty: index.ty.clone(),
                span: index_expr
                    .as_ref()
                    .map_or(span, |index| self.span(index.syntax())),
            };
            if through_trait
                && let Some(typed) = self.behavior_call(
                    "Index",
                    "at",
                    &base,
                    std::slice::from_ref(&key),
                    "`[…]`",
                    span,
                )
            {
                return typed;
            }
        }
        let tuple = match &base.ty {
            Ty::Tuple(items) => Some(items.clone()),
            _ => None,
        };
        let list_element = base.ty.as_list();
        let (sequence, element) = match (list_element, base.ty.operational().widen()) {
            (Some(element), _) => (Sequence::List, element),
            (None, Ty::String) => (Sequence::String, Ty::String),
            (None, Ty::Error) => return Typed::ERROR,
            (None, _) if base.ty.is_object() => {
                let Some(index_expr) = index_expr else {
                    return Typed::ERROR;
                };
                return self.index_object(&base, &index, &index_expr, span);
            }
            (None, other) => {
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
        // Whether the index is a tuple's, known to be in range.
        let mut known = false;
        let (kind, ty) = match index.ty.widen() {
            Ty::Range => {
                let ty = match sequence {
                    Sequence::List => Ty::List(Arc::new(element)),
                    Sequence::String => Ty::String,
                };
                (NodeKind::Slice(sequence, base.node, index_node), ty)
            }
            ty if ty.num_kind() == Some(NumKind::Int) => {
                // An index known before the program runs reads a tuple's
                // item, which must be there.
                let item = match (&tuple, &index.ty) {
                    (Some(items), Ty::Literal(LiteralTy::Int(at))) => {
                        match tuple_position(at, items.len()) {
                            Some(position) => {
                                known = true;
                                items[position].clone()
                            }
                            None => {
                                let index_span = self.span(index_expr.syntax());
                                let items = match items.len() {
                                    1 => "1 item".to_owned(),
                                    len => format!("{len} items"),
                                };
                                self.report(
                                    Diagnostic::error("this index is out of range", index_span)
                                        .with_primary_label(format!(
                                            "this is {at}, but the list has {items}"
                                        ))
                                        .with_note(
                                            "a negative index counts from the end, so `-1` is the last",
                                        ),
                                );
                                return Typed::ERROR;
                            }
                        }
                    }
                    _ => element,
                };
                (NodeKind::Index(sequence, base.node, index_node), item)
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
        let node = if known {
            self.add_known_index(kind, span)
        } else {
            self.add(kind, span)
        };
        Typed::new(node, ty)
    }

    /// `+` on two lists.
    /// Two tuples give a tuple of both's items.
    pub(crate) fn join_lists(&mut self, operands: &Operands, span: Span) -> Option<Typed> {
        let (left, right) = (operands.left.ty.as_list()?, operands.right.ty.as_list()?);
        let ty = match (&operands.left.ty, &operands.right.ty) {
            (Ty::Tuple(left), Ty::Tuple(right)) => {
                Ty::Tuple(left.iter().chain(right.iter()).cloned().collect())
            }
            _ => Ty::List(Arc::new(Ty::union([left, right]))),
        };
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
        // A type of its own with its own `Contains` answers by it, before
        // the language's own rules for lists, strings and objects.
        let fixed = Self::fixed_behavior(&haystack.ty);
        if !fixed
            && self.has_own_behavior(&haystack.ty, "Contains", "contains")
            && let Some(typed) = self.contains_call(op, operands, span)
        {
            return typed;
        }
        // A key is looked for among those the object's type lists.
        let mut keys = None;
        let kind = match haystack.ty.as_list().map_or_else(
            || match haystack.ty.as_object() {
                Some(object) => Ty::Object(object),
                None => haystack.ty.operational().widen(),
            },
            |element| Ty::List(Arc::new(element)),
        ) {
            Ty::List(element) => {
                if !needle.ty.may_equal(&element) && *element != Ty::Never {
                    let diagnostic = Diagnostic::error(
                        format!(
                            "`{symbol}` cannot look for {} in a list of `{}`",
                            needle.ty.with_article(),
                            element.widen()
                        ),
                        needle.span,
                    )
                    .with_primary_label(format!("this is {}", needle.ty.with_article()))
                    .with_label(haystack.span, format!("this is `{}`", haystack.ty.widen()))
                    .with_note("an item of another type is never equal to it");
                    self.report(self.blame(diagnostic, &[needle.span, haystack.span]));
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
            Ty::Object(object) => {
                keys = crate::keys::finding_filter(&object);
                if let Some(member) = crate::keys::not_a_key(&needle.ty) {
                    let diagnostic = Diagnostic::error(
                        format!(
                            "`{symbol}` looks for a key in an object, and a key is a value that can be compared, not {}",
                            member.with_article()
                        ),
                        needle.span,
                    )
                    .with_primary_label(format!("this is {}", needle.ty.with_article()));
                    self.report(self.blame(diagnostic, &[needle.span]));
                    return Typed::ERROR;
                }
                ContainsKind::Key
            }
            Ty::Error => return Typed::ERROR,
            // A range, or another type the language's own rules do not look
            // in, answers by its `Contains`.
            _ if !fixed
                && self.behavior_applies_with(&haystack.ty, "Contains", "contains", true)
                && let Some(typed) = self.contains_call(op, operands, span) =>
            {
                return typed;
            }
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
        // An item is looked for by `==`, which a type can say what it is
        // compared by.
        let by = match kind {
            ContainsKind::Item => self.equal_by(span),
            _ => None,
        };
        // A key follows `Equatable` as every key does.
        let needle_node = match kind {
            ContainsKind::Key => self.key_by(needle.node, needle.span),
            _ => needle.node,
        };
        let node = self.add(
            NodeKind::Contains {
                kind,
                negate: op == BinaryOp::NotIn,
                needle: needle_node,
                haystack: haystack.node,
                by,
                keys,
            },
            span,
        );
        Typed::new(node, Ty::Bool)
    }

    /// `x in xs` or `x not in xs`, at `span`, as a call of the `contains`
    /// of the right operand's `Contains`, with the left operand: `None` if
    /// no `impl` gives every value of its type the method.
    fn contains_call(&mut self, op: BinaryOp, operands: &Operands, span: Span) -> Option<Typed> {
        let shown = format!("`{}`", op.symbol());
        let call = self.behavior_call(
            "Contains",
            "contains",
            &operands.right,
            std::slice::from_ref(&operands.left),
            &shown,
            span,
        )?;
        if op != BinaryOp::NotIn {
            return Some(call);
        }
        let Some(node) = call.node else {
            return Some(call);
        };
        Some(Typed::new(self.add(NodeKind::Not(node), span), Ty::Bool))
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

/// Where `index` is in a tuple of `len` items, counting from the end if it
/// is negative; `None` if it is out of range.
pub(crate) fn tuple_position(index: &gcsl2_runtime::Int, len: usize) -> Option<usize> {
    let index = index.to_i64()?;
    let len = i64::try_from(len).ok()?;
    let at = if index < 0 { len + index } else { index };
    (0..len)
        .contains(&at)
        .then(|| usize::try_from(at).expect("checked above"))
}

/// `Some(None)` for an end left out, `Some(Some(node))` for one that is
/// right, and `None` for one that is wrong.
fn present(end: Option<Option<NodeId>>) -> Option<Option<NodeId>> {
    match end {
        None => Some(None),
        Some(node) => node.map(Some),
    }
}

/// Whether a value of type `ty` may be, or hold, a range, which cannot be
/// compared.
pub(crate) fn has_range(ty: &Ty) -> bool {
    has_range_in(ty, &mut Vec::new())
}

/// [`has_range`], with the aliases that refer to themselves already
/// looked inside in `seen`: what one holds when it comes round again, it
/// held the first time.
fn has_range_in(ty: &Ty, seen: &mut Vec<Ty>) -> bool {
    match ty {
        Ty::Named(named) if named.def.is_alias() => {
            if named.def.is_recursive() {
                if seen.contains(ty) {
                    return false;
                }
                seen.push(ty.clone());
            }
            has_range_in(named.payload(), seen)
        }
        Ty::Union(members) => members.iter().any(|member| has_range_in(member, seen)),
        Ty::Range => true,
        Ty::List(element) => has_range_in(element, seen),
        Ty::Tuple(items) => items.iter().any(|item| has_range_in(item, seen)),
        _ => false,
    }
}
