//! Execute the right subtrees of the private `joined` in iterable.gcsl.
//! Its ordinary left descent finds the entire list's length, computes the
//! first item and, only if needed, the separator. Every right call thus
//! takes a nonempty slice of a reached list and a known separator. It can
//! split the slice by position without allocating slots for each call.
//! Keep each item's own lazy computation, its demand site and the call
//! frames above it, including when a strand is cut and resumed.

use std::sync::Arc;

use gcsl2_diagnostics::Span;

use super::{MAX_CALL_DEPTH, Machine, Task, string};
use crate::error::{ErrorKind, EvalError, Sequence};
use crate::ir::{Body, JoinKind, NodeId, NodeKind, Slot, SlotRef};
use crate::lazy::{Code, Env, Lazy};
use crate::value::Value;

#[derive(Clone, Copy)]
pub(super) struct Places {
    left: Span,
    right: Span,
    item: Span,
    expression: Span,
}

pub(super) enum Joined {
    Start(Places),
    Right(Places, usize, usize),
    Finish(Arc<str>, Span),
}

impl Machine<'_> {
    /// Match the two recursive call sites and `step[0]` in the bundled
    /// body. Near the call limit leave even its list operations intact.
    pub(super) fn joined_right(
        &self,
        body: &Body,
        args: &[Option<SlotRef>],
        call: NodeId,
    ) -> Option<(Places, Lazy, Lazy)> {
        if self.calls + usize::BITS as usize + 8 >= MAX_CALL_DEPTH {
            return None;
        }
        let [Some(parts), Some(separator)] = args else {
            return None;
        };
        let code = self.code();
        let mut item = None;
        let mut sum = None;
        for i in body.input_count()..body.slot_count() {
            let node = code.node(body.initializer(Slot::new(i))?);
            match node.kind {
                NodeKind::If {
                    branches: [_, index],
                    ..
                } if matches!(code.node(index).kind, NodeKind::Index(Sequence::List, ..)) => {
                    item = Some(code.node(index).span);
                }
                NodeKind::Join(JoinKind::String, prefix, right) if right == call => {
                    let NodeKind::Join(JoinKind::String, left, _) = code.node(prefix).kind else {
                        return None;
                    };
                    sum = Some((code.node(left).span, node.span));
                }
                _ => {}
            }
        }
        let (left, expression) = sum?;
        let places = Places {
            left,
            right: code.node(call).span,
            item: item?,
            expression,
        };
        Some((
            places,
            self.env().slot(self.program, *parts).clone(),
            self.env().slot(self.program, *separator).clone(),
        ))
    }

    pub(super) fn start_joined(
        &mut self,
        (places, parts, separator): (Places, Lazy, Lazy),
    ) -> Result<(), EvalError> {
        self.join_frame(places.right)?;
        self.tasks.push(Task::Joined(Joined::Start(places)));
        self.force_later(separator);
        self.force_later(parts);
        Ok(())
    }

    fn join_frame(&mut self, span: Span) -> Result<(), EvalError> {
        // Suspended work may be resumed under a different caller.
        if self.calls >= MAX_CALL_DEPTH {
            return Err(EvalError::new(ErrorKind::CallTooDeep, span));
        }
        let env = self.env();
        self.envs.push(Env {
            fragment: env.fragment,
            body: env.body,
            code: Code::Entry,
            values: Default::default(),
        });
        self.calls += 1;
        self.tasks.push(Task::Return(span));
        Ok(())
    }

    pub(super) fn join_parts(&mut self, work: Joined) -> Result<(), EvalError> {
        // Each subtree leaves its last item above the same list. Keeping
        // the list on the value stack lets suspended strands trace its
        // dependencies and dismantle it just like any other list.
        match work {
            Joined::Start(places) => {
                let separator = string(self.pop());
                let Some(Value::List(list)) = self.values.last() else {
                    unreachable!("a right half is a list slice");
                };
                let end = list.len().expect("the parent found the length");
                self.tasks
                    .push(Task::Joined(Joined::Finish(separator, places.expression)));
                self.join_half(places, 0, end)?;
            }
            Joined::Right(places, from, to) => {
                self.pop();
                self.join_frame(places.right)?;
                self.join_half(places, from, to)?;
            }
            Joined::Finish(separator, span) => {
                let last = self.pop();
                let Value::List(list) = self.pop() else {
                    unreachable!("the slice is on the stack");
                };
                let items = list.finished().expect("the parent found the length");
                self.values.push(if items.len() == 1 {
                    last
                } else {
                    Value::String(combine(items, &separator, span)?)
                });
            }
        }
        Ok(())
    }

    fn join_half(&mut self, places: Places, from: usize, mut to: usize) -> Result<(), EvalError> {
        while to - from > 1 {
            let half = from + (to - from) / 2;
            self.tasks
                .push(Task::Joined(Joined::Right(places, half, to)));
            self.join_frame(places.left)?;
            to = half;
        }
        let Some(Value::List(list)) = self.values.last() else {
            unreachable!("the slice is on the stack");
        };
        let item = list.finished_item(from).clone();
        self.force_at(&item, Some(places.item));
        Ok(())
    }
}

/// Once the slice's items have all succeeded, assemble it in one buffer
/// instead of copying the text once per level of the call tree.
fn combine(items: &[Lazy], separator: &str, span: Span) -> Result<Arc<str>, EvalError> {
    fn text(item: &Lazy) -> &Arc<str> {
        let Some(Value::String(text)) = item.computed().map(Value::plain_ref) else {
            unreachable!("each item was forced as a string");
        };
        text
    }
    let mut parts = items.iter().map(text);
    if separator.is_empty() {
        let mut nonempty = parts.clone().filter(|part| !part.is_empty());
        let first = nonempty.next();
        if nonempty.next().is_none() {
            return Ok(first.unwrap_or_else(|| text(&items[0])).clone());
        }
    }
    let bytes = separator.len().checked_mul(parts.len() - 1).and_then(|n| {
        parts
            .clone()
            .try_fold(n, |total, s| total.checked_add(s.len()))
    });
    let mut result = super::text::buffer(bytes, span)?;
    let first = parts.next().expect("a nonempty slice");
    result.push_str(first);
    for part in parts {
        result.push_str(separator);
        result.push_str(part);
    }
    Ok(result.into())
}
