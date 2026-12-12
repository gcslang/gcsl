//! The precise type after integer promotion. A bound constrains the
//! argument without erasing its other fields or the length of a tuple.
//! The resulting type is also the one the caller converts the value to.

use crate::ty::SharedType;
use crate::{Literal, ObjectTy, Ty};
use std::collections::HashMap;
use std::sync::Arc;

/// The caller has established that `given` fits `expected` with conversion.
pub(crate) fn promoted(given: &Ty, expected: &Ty) -> Ty {
    Promotion::default().apply(given, expected)
}

#[derive(Default)]
struct Promotion {
    // A pair of records may recur down many paths. Hold the inputs too,
    // since a bound can produce a temporary type during this walk.
    known: HashMap<(SharedType, SharedType), (Ty, Ty, Ty)>,
    recursive: Vec<(Ty, Ty)>,
}

impl Promotion {
    fn apply(&mut self, given: &Ty, expected: &Ty) -> Ty {
        let key = SharedType::for_conversion(given).zip(SharedType::for_conversion(expected));
        if let Some((_, _, ty)) = key.as_ref().and_then(|key| self.known.get(key)) {
            return ty.clone();
        }
        if given.fits(expected) {
            return given.clone();
        }

        let recursive = |ty: &Ty| {
            matches!(ty, Ty::Var(_)) || matches!(ty, Ty::Named(named) if named.def.is_recursive())
        };
        let recur = recursive(given) || recursive(expected);
        if recur {
            let pair = (given.clone(), expected.clone());
            if self.recursive.contains(&pair) {
                // The same edge will be converted by the recursive
                // plan for the destination, without another unfolding.
                return expected.clone();
            }
            self.recursive.push(pair);
        }
        let ty = self.convert(given, expected);
        if recur {
            self.recursive.pop();
        }
        if let Some(key) = key {
            self.known
                .insert(key, (given.clone(), expected.clone(), ty.clone()));
        }
        ty
    }

    fn convert(&mut self, given: &Ty, expected: &Ty) -> Ty {
        match (given.unfold(), expected.unfold()) {
            (_, Ty::Float) => Ty::Float,
            (Ty::Union(members), _) => Ty::union(members.iter().map(|ty| self.apply(ty, expected))),
            (_, Ty::Union(members)) => members
                .iter()
                .find(|ty| given.fits_converting(ty))
                .map_or_else(|| given.clone(), |ty| self.apply(given, ty)),
            (Ty::Named(named), _) => self.apply(named.payload(), expected),
            (Ty::Var(var), _) => self.apply(&var.bound(), expected),
            (Ty::Tuple(items), Ty::Tuple(targets)) => Ty::Tuple(
                items
                    .iter()
                    .zip(targets.iter())
                    .map(|(item, target)| self.apply(item, target))
                    .collect(),
            ),
            (Ty::Tuple(items), Ty::List(target)) => {
                Ty::Tuple(items.iter().map(|item| self.apply(item, target)).collect())
            }
            (Ty::List(item), Ty::List(target)) => Ty::List(Arc::new(self.apply(item, target))),
            (Ty::Object(object), Ty::Object(target)) => self.record(object, target),
            // Parameter conversions happen in the function itself.
            (Ty::Function(_), Ty::Function(_)) => expected.clone(),
            _ => given.clone(),
        }
    }

    fn record(&mut self, object: &ObjectTy, target: &ObjectTy) -> Ty {
        let rest = |key: &Ty| {
            target
                .rests()
                .iter()
                .find(|(keys, _)| key.fits(keys))
                .map(|(_, ty)| ty)
        };
        let fields = object
            .fields()
            .iter()
            .map(|(name, ty)| {
                let wanted = target
                    .field(name)
                    .map(|(_, ty)| ty)
                    .or_else(|| rest(&Ty::Literal(Literal::String(name.clone()))));
                (
                    name.clone(),
                    wanted.map_or_else(|| ty.clone(), |want| self.apply(ty, want)),
                )
            })
            .collect();
        if object.keyed_fields().is_empty() && object.rests().is_empty() {
            return Ty::Object(Arc::new(object.with_fields(fields)));
        }
        let keyed = object
            .keyed_fields()
            .iter()
            .map(|(key, ty)| {
                let wanted = target.keyed_field(key).or_else(|| rest(key));
                (
                    key.clone(),
                    wanted.map_or_else(|| ty.clone(), |want| self.apply(ty, want)),
                )
            })
            .collect();
        let rests = object
            .rests()
            .iter()
            .map(|(key, ty)| {
                let wanted = target
                    .rests()
                    .iter()
                    .find(|(keys, _)| key.intersect(keys) != Ty::Never);
                (
                    key.clone(),
                    wanted.map_or_else(|| ty.clone(), |(_, want)| self.apply(ty, want)),
                )
            })
            .collect();
        Ty::Object(Arc::new(
            ObjectTy::keyed(object.spreads().to_vec(), fields, keyed, rests).carrying(object),
        ))
    }
}
