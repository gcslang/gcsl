//! A branch can yield the same keys as another, yet fit a different
//! projection. Keep its source type until the result is converted. Testing
//! the values of the fields at runtime would break laziness.

use std::collections::HashMap;
use std::sync::Arc;

use gcsl2_diagnostics::Span;
use gcsl2_runtime::ir::{NodeId, NodeKind};

use crate::{Checker, Ty};

#[derive(Default)]
pub(crate) struct BranchSources {
    sources: HashMap<NodeId, Arc<[Ty]>>,
    // The builder reuses node numbers when a trial is undone.
    added: Vec<NodeId>,
}

impl BranchSources {
    pub(crate) fn record(&mut self, node: NodeId, ty: &Ty, sources: impl IntoIterator<Item = Ty>) {
        let Ty::Union(members) = ty else { return };
        let mut structured = members.iter().filter(|member| {
            matches!(
                member,
                Ty::Object(_)
                    | Ty::List(_)
                    | Ty::Tuple(_)
                    | Ty::Named(_)
                    | Ty::Var(_)
                    | Ty::Function(_)
            )
        });
        if structured.nth(1).is_some() {
            self.sources.insert(node, sources.into_iter().collect());
            self.added.push(node);
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.added.len()
    }

    pub(crate) fn truncate(&mut self, len: usize) {
        for node in self.added.drain(len..) {
            self.sources.remove(&node);
        }
    }
}

impl Checker<'_> {
    /// Distribute a projection over an `if` or `match`. The selector,
    /// guards and arm computations are unchanged. Only the chosen arm
    /// runs, and the conversion sees that arm's type before the join.
    pub(crate) fn project_branches(
        &mut self,
        node: NodeId,
        target: &Ty,
        span: Span,
    ) -> Option<NodeId> {
        if self.branch_sources.sources.is_empty() {
            return None;
        }
        if let NodeKind::Guarded(nodes) = self.builder.kind(node) {
            let mut nodes = nodes.clone();
            let last = nodes.last_mut()?;
            *last = self.project_branches(*last, target, span)?;
            return Some(self.add(NodeKind::Guarded(nodes), span));
        }
        // A bound choice is shared by its readers. Reuse the value in
        // its existing slot in every arm, never the initializer's code.
        // Only follow local reads directly to a choice: crossing a guard
        // here could run its selector before the original steps.
        let mut root = node;
        while let NodeKind::Load(slot) = self.builder.kind(root)
            && slot.up == 0
        {
            root = self.builder.local_initializer(slot.slot)?;
        }
        self.project_choice(root, (root != node).then_some(node), target, span)
    }

    fn project_choice(
        &mut self,
        node: NodeId,
        shared: Option<NodeId>,
        target: &Ty,
        span: Span,
    ) -> Option<NodeId> {
        let sources = self.branch_sources.sources.get(&node)?.clone();
        // A read might be narrowed to only some of the original arms.
        if shared.is_some() && !sources.iter().all(|source| source.fits_converting(target)) {
            return None;
        }
        let mut kind = self.builder.kind(node).clone();
        let arms: &mut [NodeId] = match &mut kind {
            NodeKind::If { branches, .. } => branches,
            // Reusing a selector slot is cheap. Do not replay a dynamic
            // type test when converting a previously bound match.
            NodeKind::Match { guards, .. } if shared.is_some() && !guards.is_empty() => {
                return None;
            }
            NodeKind::Match { arms, .. } => arms,
            _ => unreachable!("only branch joins carry source types"),
        };
        // A catch's synthetic final rethrow has no corresponding source.
        for (arm, source) in arms.iter_mut().zip(sources.iter()) {
            let original = *arm;
            if let Some(load) = shared {
                *arm = load;
            }
            if *source == Ty::Never {
                continue;
            }
            let nested = if shared.is_some() {
                self.project_choice(original, shared, target, span)
            } else {
                self.project_branches(original, target, span)
            };
            if let Some(nested) = nested {
                *arm = nested;
            } else if let Some(plan) = self.coercion(source, target, true) {
                *arm = self.add(NodeKind::Coerce(*arm, Arc::new(plan)), span);
            }
        }
        Some(self.add(kind, span))
    }
}
