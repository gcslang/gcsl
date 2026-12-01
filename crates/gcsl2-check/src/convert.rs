//! Converting a value to a type it fits.
//!
//! A value given a type, by a written type, a parameter or a declared
//! result, becomes exactly that type. An integer where a float is expected
//! becomes a float, and an object given a type with fewer fields loses the
//! others, inside lists and other objects too. The new object shares the
//! original's lazy values, so nothing is computed by converting.
//!
//! The checker works out a [`Coercion`] from the type expected, which the
//! runtime applies to whatever value arrives. The value's own type only
//! decides whether converting is needed at all.

use std::sync::Arc;

use gcsl2_runtime::ir::Coercion;

use crate::Ty;

/// How to convert a value of type `source`, which fits `target` once
/// integers are converted to floats, to exactly `target`; `None` if it
/// needs no converting. If `strip` is not set, objects keep their fields,
/// and only integers are converted.
pub(crate) fn coercion(source: &Ty, target: &Ty, strip: bool) -> Option<Coercion> {
    match target {
        Ty::Float => source
            .members()
            .iter()
            .any(|member| matches!(member, Ty::Int | Ty::Literal(crate::Literal::Int(_))))
            .then_some(Coercion::Float),
        Ty::Object(target_object) => {
            let objects: Vec<&crate::ObjectTy> = source
                .members()
                .iter()
                .filter_map(|member| match member {
                    Ty::Object(object) => Some(&**object),
                    _ => None,
                })
                .collect();
            let fields: Vec<Option<Arc<Coercion>>> = target_object
                .fields()
                .iter()
                .map(|(name, field_target)| {
                    let field_source = Ty::union(
                        objects
                            .iter()
                            .filter_map(|object| object.field(name).map(|(_, ty)| ty.clone())),
                    );
                    coercion(&field_source, field_target, strip).map(Arc::new)
                })
                .collect();
            // Every object it can be already has exactly these fields.
            let exact = objects.iter().all(|object| {
                object.fields().len() == target_object.fields().len()
                    && target_object
                        .fields()
                        .iter()
                        .all(|(name, _)| object.field(name).is_some())
            });
            if strip {
                if exact && fields.iter().all(Option::is_none) {
                    return None;
                }
                return Some(Coercion::Object {
                    shape: Arc::new(target_object.shape()),
                    fields,
                });
            }
            // Without stripping, the object keeps its fields, and those that
            // need it are converted. That needs one shape to keep.
            let [object] = objects[..] else {
                return None;
            };
            let fields: Vec<Option<Arc<Coercion>>> = object
                .fields()
                .iter()
                .map(|(name, ty)| {
                    let (_, target) = target_object.field(name)?;
                    coercion(ty, target, strip).map(Arc::new)
                })
                .collect();
            fields
                .iter()
                .any(Option::is_some)
                .then(|| Coercion::Object {
                    shape: Arc::new(object.shape()),
                    fields,
                })
        }
        // A function in an object that loses fields keeps reading the
        // object it is taken from.
        Ty::Function(_) if strip => Some(Coercion::Method),
        Ty::List(target_element) => {
            let element = source.as_list()?;
            coercion(&element, target_element, strip).map(|item| Coercion::List(Arc::new(item)))
        }
        Ty::Tuple(target_items) => {
            let items: Vec<Option<Arc<Coercion>>> = match source {
                Ty::Tuple(items) if items.len() == target_items.len() => items
                    .iter()
                    .zip(target_items.iter())
                    .map(|(item, target)| coercion(item, target, strip).map(Arc::new))
                    .collect(),
                _ => {
                    let element = source.as_list()?;
                    target_items
                        .iter()
                        .map(|target| coercion(&element, target, strip).map(Arc::new))
                        .collect()
                }
            };
            items
                .iter()
                .any(Option::is_some)
                .then_some(Coercion::Tuple(items))
        }
        Ty::Union(members) => {
            // An integer stays one where the union takes integers.
            let takes_ints = Ty::Int.fits(target);
            let mut coercions: Vec<Coercion> = members
                .iter()
                .filter(|member| !(takes_ints && **member == Ty::Float))
                .filter_map(|member| coercion(source, member, strip))
                .collect();
            match coercions.len() {
                0 => None,
                1 => coercions.pop(),
                _ => Some(Coercion::Union(coercions)),
            }
        }
        _ => None,
    }
}
