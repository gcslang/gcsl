//! The fields an object type describes, as the methods of every object
//! see them. See `docs/design/object-methods.md`.

use std::sync::Arc;

use crate::Ty;
use crate::ty::{DeclId, Literal, ObjectTy};

/// One of the fields an object type describes: a named field, a field with
/// another key, or a type for other fields.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Entry {
    /// The type of its key: a literal for a field the type lists.
    pub(crate) key: Ty,
    /// The type of its value.
    pub(crate) value: Ty,
    /// Whether every object of the type has it: a field the type lists is
    /// there, and one a type for other fields describes may not be.
    pub(crate) present: bool,
}

/// The object types `ty`'s values are, each as operations on it see it: an
/// alias as the type it names, a distinct type or a member as its payload,
/// and a type parameter as its bound. `None` if a value of it can be
/// something other than an object.
pub(crate) fn object_members(ty: &Ty) -> Option<Vec<Arc<ObjectTy>>> {
    let mut found = Vec::new();
    for member in ty.operational().members().iter() {
        match member {
            Ty::Object(object) => found.push(object.clone()),
            Ty::Never | Ty::Error => {}
            _ => return None,
        }
    }
    Some(found)
}

/// The entries of `object`: its named fields, its fields with other keys,
/// its types for other fields, and those of each type parameter it
/// spreads, by the parameter's bound, which lists the fields such a value
/// is seen to have.
pub(crate) fn entries(object: &ObjectTy) -> Vec<Entry> {
    let mut found = Vec::new();
    entries_into(object, &mut found, &mut Vec::new());
    found
}

fn entries_into(object: &ObjectTy, found: &mut Vec<Entry>, seen: &mut Vec<DeclId>) {
    for spread in object.spreads() {
        if let Ty::Var(var) = spread.unfold() {
            if seen.contains(var.id()) {
                continue;
            }
            seen.push(var.id().clone());
        }
        for member in object_members(spread).unwrap_or_default() {
            entries_into(&member, found, seen);
        }
    }
    for (name, value) in object.fields() {
        let key = Ty::Literal(Literal::String(name.clone()));
        found.retain(|entry: &Entry| !(entry.present && entry.key == key));
        found.push(Entry {
            key,
            value: value.clone(),
            present: true,
        });
    }
    for (key, value) in object.keyed_fields() {
        found.retain(|entry: &Entry| !(entry.present && entry.key == *key));
        found.push(Entry {
            key: key.clone(),
            value: value.clone(),
            present: true,
        });
    }
    for (key, value) in object.rests() {
        found.push(Entry {
            key: key.clone(),
            value: value.clone(),
            present: false,
        });
    }
}
