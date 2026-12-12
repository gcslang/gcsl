//! TestType checks list items and object fields, but sees only the shape
//! of a callable. A successful test must not ascribe parameter or result
//! types to a callback that its value need not have.

use std::collections::HashMap;

use crate::ty::{DefKind, SharedType};
use crate::{Checker, Ty};

impl Checker<'_> {
    pub(crate) fn undecidable_callable_test(source: &Ty, target: &Ty) -> bool {
        Calls::default().check(source, target)
    }
}

#[derive(Default)]
struct Calls {
    // Recursive aliases generate fresh uses. Compare their arguments
    // and the corresponding source, not just the declaration.
    active: Vec<(Ty, Ty)>,
    visits: usize,
    shared: HashMap<SharedType, Vec<(Ty, Ty)>>,
}

impl Calls {
    fn check(&mut self, source: &Ty, target: &Ty) -> bool {
        self.visits += 1;
        if self.visits > 16
            && let Some(key) = SharedType::for_conversion(target)
        {
            let pairs = self.shared.entry(key).or_default();
            if pairs.iter().any(|(given, _)| given == source) {
                return false;
            }
            // Retain temporary inputs while their keys are in use.
            pairs.push((source.clone(), target.clone()));
        }
        match target {
            Ty::Named(named) if named.def.is_recursive() => {
                let pair = (source.clone(), target.clone());
                if self.active.contains(&pair) {
                    return false;
                }
                self.active.push(pair);
                let found = self.parts(source, target);
                self.active.pop();
                found
            }
            _ => self.parts(source, target),
        }
    }

    fn parts(&mut self, source: &Ty, target: &Ty) -> bool {
        match target {
            Ty::Named(named) if named.def.is_alias() => self.check(source, named.payload()),
            Ty::Union(items) => items.iter().any(|ty| self.check(source, ty)),
            Ty::Function(function) if !function.decided_by_shape() => {
                let shape = function.shape();
                source
                    .operational()
                    .test_members()
                    .iter()
                    .any(|member| match member {
                        Ty::Any | Ty::Callable | Ty::Lambda(_) => true,
                        Ty::Function(given) => !given.fits(function) && given.shape().fits(&shape),
                        _ => false,
                    })
            }
            Ty::List(item) => {
                source
                    .operational()
                    .test_members()
                    .iter()
                    .any(|member| match member {
                        Ty::Any => self.check(&Ty::Any, item),
                        Ty::List(given) => self.check(given, item),
                        Ty::Tuple(given) => given.iter().any(|ty| self.check(ty, item)),
                        _ => false,
                    })
            }
            Ty::Object(_) | Ty::Tuple(_) => {
                source.operational().test_members().iter().any(|member| {
                    if member.fits(target) {
                        return false;
                    }
                    let Some(fields) = Checker::test_fields(member, target) else {
                        return false;
                    };
                    if fields.into_iter().any(|(a, b)| self.check(&a, b)) {
                        return true;
                    }
                    if let Ty::Object(row) = target
                        && matches!(member, Ty::Any | Ty::Object(_))
                    {
                        return row.rests().iter().any(|(_, ty)| self.check(&Ty::Any, ty));
                    }
                    false
                })
            }
            Ty::Named(named)
                if !named.args.is_empty()
                    && matches!(named.def.kind, DefKind::Distinct | DefKind::Member { .. }) =>
            {
                // The mark guarantees the declaration's fixed fields.
                // It says nothing about the applied type arguments.
                source.test_members().iter().any(|given| {
                    let payload = match given {
                        Ty::Named(actual) if actual.def.id() == named.def.id() => {
                            actual.payload().clone()
                        }
                        Ty::Any | Ty::Var(_) => named.def.target().vars_as_bounds(),
                        _ => return false,
                    };
                    !payload.fits(named.payload()) && self.check(&payload, named.payload())
                })
            }
            // A Type<X> here tests a type value with full signatures.
            // No callable is read from it.
            _ => false,
        }
    }
}
