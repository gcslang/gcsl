//! A concrete bound can ask for the very trait being specialized.
//! Check its impls under a local assumption path, without caching the
//! result of a partial search in a shared named type.

use std::collections::HashMap;

use super::{Branch, DeclId, DefKind, Ty};

impl Ty {
    /// Follow plain aliases, retaining a trait and its applied arguments.
    /// A provisional declaration may still have a cycle to diagnose.
    pub(crate) fn unfold_plain_aliases(&self) -> &Ty {
        let mut ty = self;
        while let Ty::Named(name) = ty
            && matches!(name.def.kind, DefKind::Alias)
            && name.def.recursion_checked()
        {
            ty = name.payload();
        }
        ty
    }
}

#[derive(Default)]
pub(super) struct Proof {
    active: Vec<(DeclId, Vec<Ty>)>,
}

impl Proof {
    /// The receivers that can witness a direct trait bound. Never try to
    /// expand an arbitrary structure that contains the owner of this
    /// check, nor a provisional declaration whose heads are still unknown.
    pub(super) fn receivers(&mut self, var: &DeclId, args: &[Ty], bound: &Ty) -> Option<Ty> {
        let Ty::Named(required) = bound.unfold_plain_aliases() else {
            return None;
        };
        let shape = required.def.shape()?;
        if required.def.target() == Ty::Error {
            return None;
        }
        // As in the runtime's Fitting::receiver_for, an impl cannot
        // justify itself or require a growing series of arguments.
        let mut previous = self
            .active
            .iter()
            .rev()
            .filter(|(id, _)| id == var)
            .map(|(_, args)| args);
        if let Some(prior) = previous.next()
            && (prior == args || size(args) > size(prior) || previous.any(|a| a == args))
        {
            return Some(Ty::Never);
        }
        self.active.push((var.clone(), args.to_vec()));
        let result = Ty::written_union(shape.heads.iter().filter_map(|head| {
            head.kept_in(required.def.id(), &required.args, &shape.variance, self)
        }));
        self.active.pop();
        Some(result)
    }
}

/// Height and widest union, without following declared meanings. The
/// second measure accounts for tuple items bound to a list parameter.
fn size(args: &[Ty]) -> (usize, usize) {
    fn height(ty: &Ty, seen: &mut HashMap<Branch, usize>, width: &mut usize) -> usize {
        if let Some(key) = Branch::of(ty)
            && let Some(depth) = seen.get(&key)
        {
            return *depth;
        }
        if let Ty::Union(items) = ty {
            *width = (*width).max(items.len());
        }
        let mut visit = |ty: &Ty| height(ty, seen, width);
        let depth = 1 + match ty {
            Ty::Named(n) => n.args.iter().map(visit).max(),
            Ty::List(t) | Ty::Type(t) | Ty::Exact(t) => Some(visit(t)),
            Ty::Tuple(items) | Ty::Union(items) => items.iter().map(visit).max(),
            Ty::Object(o) => o
                .fields()
                .iter()
                .map(|(_, t)| t)
                .chain(o.spreads())
                .chain(
                    o.keyed_fields()
                        .iter()
                        .chain(o.rests())
                        .flat_map(|(k, v)| [k, v]),
                )
                .map(visit)
                .max(),
            Ty::Function(f) => f
                .params
                .iter()
                .map(|p| &p.ty)
                .chain([&f.result])
                .map(visit)
                .max(),
            _ => None,
        }
        .unwrap_or(0);
        if let Some(key) = Branch::of(ty) {
            seen.insert(key, depth);
        }
        depth
    }
    let mut seen = HashMap::new();
    let mut width = 0;
    let depth = args
        .iter()
        .map(|arg| height(arg, &mut seen, &mut width))
        .max()
        .unwrap_or(0);
    (depth, width)
}
