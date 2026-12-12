//! How a callback argument crosses a call. A call-only parameter takes
//! an extra state input and returns its updated state. A value parameter
//! takes neither, even when its type parameter is bound to a callable.

use std::collections::HashMap;
use std::sync::Arc;

use super::{DeclId, DefKind, NamedTy, ParamTy, Ty};

impl ParamTy {
    /// Does a caller have to pass state at this position?
    pub(crate) fn call_only(&self) -> bool {
        !self.escaping && !self.rest && self.ty.is_callback()
    }
}

impl Ty {
    pub(crate) fn is_callback(&self) -> bool {
        self.callback_kind() == Some(true)
    }

    /// Look through aliases without expanding the types inside a callable.
    /// This runs during substitution itself. Unfolding a recursive alias
    /// such as `type Visit<T> = (Visit<T>): T` here would start the same
    /// substitution again. A trait, a bound or a union is a value parameter
    /// regardless of which callables currently fit it.
    ///
    /// None means a forward reference still needs its declaration.
    pub(crate) fn callback_kind(&self) -> Option<bool> {
        match self {
            Ty::Function(_) => Some(true),
            Ty::Named(named) if matches!(named.def.kind, DefKind::Alias) => alias_callback(named),
            _ => Some(false),
        }
    }
}

/// Resolve just the outer constructor of each alias. An identity alias
/// names a parameter, so continue at the corresponding argument. Keep the
/// answer *before* selecting the argument: `Id<Id<Int>>` visits the same
/// declaration twice with different arguments.
fn alias_callback(first: &Arc<NamedTy>) -> Option<bool> {
    // A single alias doesn't need a traversal or a clone of its body.
    {
        let target = first
            .def
            .target
            .lock()
            .expect("a type's meaning is never poisoned");
        match target.as_ref()? {
            Ty::Named(named) if matches!(named.def.kind, DefKind::Alias) => {}
            Ty::Var(_) => {}
            other => return Some(matches!(other, Ty::Function(_))),
        }
    }
    let mut path: Vec<Arc<NamedTy>> = Vec::new();
    let mut heads: HashMap<DeclId, Ty> = HashMap::new();
    let mut ty = Ty::Named(first.clone());
    loop {
        if let Ty::Named(named) = &ty
            && matches!(named.def.kind, DefKind::Alias)
        {
            let def = &named.def;
            if let Some(head) = heads.get(def.id()) {
                ty = argument(named, head);
            } else {
                let target = def
                    .target
                    .lock()
                    .expect("a type's meaning is never poisoned")
                    .clone()?;
                // An unguarded cycle is reported at its declaration.
                heads.insert(def.id().clone(), Ty::Error);
                path.push(named.clone());
                ty = target;
            }
            continue;
        }
        let Some(named) = path.pop() else {
            return Some(matches!(ty, Ty::Function(_)));
        };
        heads.insert(named.def.id().clone(), ty.clone());
        ty = argument(&named, &ty);
    }
}

fn argument(named: &NamedTy, head: &Ty) -> Ty {
    if let Ty::Var(var) = head
        && let Some(index) = named.def.params.iter().position(|p| p.id == var.id)
        && let Some(arg) = named.args.get(index)
    {
        return arg.clone();
    }
    head.clone()
}
