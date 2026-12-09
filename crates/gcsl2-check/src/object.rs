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

/// A method of every object, or of every iterable that makes an object,
/// whose result's type is worked out from what it is called on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Method {
    Len,
    IsEmpty,
    Keys,
    Values,
    Entries,
    Has,
    Get,
    Each,
    Filter,
    Pick,
    Omit,
    MapValues,
    MapKeys,
    Merge,
    MergeDeep,
    Group,
    Keyed,
    ToObject,
}

impl Method {
    /// The method of every object named `name`, if there is one.
    pub(crate) fn of_object(name: &str) -> Option<Self> {
        Some(match name {
            "len" => Self::Len,
            "isEmpty" => Self::IsEmpty,
            "keys" => Self::Keys,
            "values" => Self::Values,
            "entries" => Self::Entries,
            "has" => Self::Has,
            "get" => Self::Get,
            "each" => Self::Each,
            "filter" => Self::Filter,
            "pick" => Self::Pick,
            "omit" => Self::Omit,
            "mapValues" => Self::MapValues,
            "mapKeys" => Self::MapKeys,
            "merge" => Self::Merge,
            "mergeDeep" => Self::MergeDeep,
            _ => return None,
        })
    }

    /// The method of every iterable that makes an object named `name`, if
    /// there is one.
    pub(crate) fn of_iterable(name: &str) -> Option<Self> {
        Some(match name {
            "group" => Self::Group,
            "keyed" => Self::Keyed,
            "toObject" => Self::ToObject,
            _ => return None,
        })
    }

    /// Whether it sees only the fields its receiver's type lists. `merge`
    /// and `mergeDeep` are spreads, which copy every field.
    pub(crate) fn sees_view(self) -> bool {
        !matches!(
            self,
            Self::Merge | Self::MergeDeep | Self::Group | Self::Keyed | Self::ToObject
        )
    }

    /// Whether it is a method of every object.
    pub(crate) fn is_object(self) -> bool {
        !matches!(self, Self::Group | Self::Keyed | Self::ToObject)
    }
}

/// The type of the keys of `entries`.
pub(crate) fn keys_of(entries: &[Entry]) -> Ty {
    Ty::union(entries.iter().map(|entry| entry.key.clone()))
}

/// The type of the values of `entries`.
pub(crate) fn values_of(entries: &[Entry]) -> Ty {
    Ty::union(entries.iter().map(|entry| entry.value.clone()))
}

/// The type of a pair of a key and its value of `entries`: one pair type
/// for each, so that each key keeps its value's type.
pub(crate) fn pairs_of(entries: &[Entry]) -> Ty {
    Ty::union(
        entries
            .iter()
            .map(|entry| Ty::Tuple(Arc::from([entry.key.clone(), entry.value.clone()]))),
    )
}

/// The object type of `entries`: each present one a field, named if its
/// key is a string, and each other a type for other fields, which may be
/// absent.
pub(crate) fn object_of(entries: &[Entry]) -> Ty {
    let mut fields: Vec<(Arc<str>, Ty)> = Vec::new();
    let mut keyed: Vec<(Ty, Ty)> = Vec::new();
    let mut rests: Vec<(Ty, Ty)> = Vec::new();
    for entry in entries {
        match (&entry.key, entry.present) {
            (Ty::Literal(Literal::String(name)), true) => {
                match fields.iter_mut().find(|(listed, _)| listed == name) {
                    Some((_, ty)) => *ty = Ty::union([ty.clone(), entry.value.clone()]),
                    None => fields.push((name.clone(), entry.value.clone())),
                }
            }
            (key @ (Ty::Literal(_) | Ty::None), true) => {
                match keyed.iter_mut().find(|(listed, _)| listed == key) {
                    Some((_, ty)) => *ty = Ty::union([ty.clone(), entry.value.clone()]),
                    None => keyed.push((key.clone(), entry.value.clone())),
                }
            }
            (key, _) => rests.push((key.clone(), entry.value.clone())),
        }
    }
    Ty::Object(Arc::new(ObjectTy::keyed(Vec::new(), fields, keyed, rests)))
}

/// The entries of each object type a receiver of type `ty` is: one list
/// for each. `None` if a value of it can be something other than an
/// object.
pub(crate) fn receiver_entries(ty: &Ty) -> Option<Vec<Vec<Entry>>> {
    Some(
        object_members(ty)?
            .iter()
            .map(|member| entries(member))
            .collect(),
    )
}

/// Whether a key of type `key` can be one of `entry`'s.
fn may_be(key: &Ty, entry: &Entry) -> bool {
    key.intersect(&entry.key) != Ty::Never
}

/// Whether a key of type `key` can be one of `entry`'s, among `entries`,
/// an object type's: a type for other fields does not take a key the type
/// lists.
fn may_be_among(key: &Ty, entry: &Entry, entries: &[Entry]) -> bool {
    may_be(key, entry)
        && (entry.present
            || !entries
                .iter()
                .any(|listed| listed.present && certainly(key, listed)))
}

/// Whether `key` is a key that is certainly `entry`'s: both one literal.
fn certainly(key: &Ty, entry: &Entry) -> bool {
    matches!(key, Ty::Literal(_) | Ty::None) && *key == entry.key
}

/// What `pick` gives, for a receiver whose members have `members`, given
/// keys of the types `keys`: the entries a key can be, each present if a
/// key is certainly it and it is present. A type for other fields keeps
/// only the keys it can be given.
pub(crate) fn picked(members: &[Vec<Entry>], keys: &[Ty]) -> Ty {
    Ty::union(members.iter().map(|entries| {
        let mut kept = Vec::new();
        for entry in entries {
            let matching: Vec<&Ty> = keys
                .iter()
                .filter(|key| may_be_among(key, entry, entries))
                .collect();
            if matching.is_empty() {
                continue;
            }
            if entry.present {
                kept.push(Entry {
                    present: matching.iter().any(|key| certainly(key, entry)),
                    ..entry.clone()
                });
            } else {
                kept.push(Entry {
                    key: Ty::union(matching.iter().map(|key| key.intersect(&entry.key))),
                    value: entry.value.clone(),
                    present: false,
                });
            }
        }
        object_of(&kept)
    }))
}

/// What `omit` gives: each field a key is certainly is left out, and one
/// a key may be is kept, but may be absent.
pub(crate) fn omitted(members: &[Vec<Entry>], keys: &[Ty]) -> Ty {
    Ty::union(members.iter().map(|entries| {
        let mut kept = Vec::new();
        for entry in entries {
            if entry.present && keys.iter().any(|key| certainly(key, entry)) {
                continue;
            }
            let may = keys.iter().any(|key| may_be(key, entry));
            kept.push(Entry {
                present: entry.present && !may,
                ..entry.clone()
            });
        }
        object_of(&kept)
    }))
}

/// The keys of `keys` that no entry of any member can be, which a call
/// that looks for them is warned about: literals, and `none`.
pub(crate) fn never_found<'k>(members: &[Vec<Entry>], keys: &'k [Ty]) -> Vec<&'k Ty> {
    keys.iter()
        .filter(|key| matches!(key, Ty::Literal(_) | Ty::None))
        .filter(|key| {
            !members
                .iter()
                .any(|entries| entries.iter().any(|entry| may_be(key, entry)))
        })
        .collect()
}

/// The type of the value of a field with a key of type `key`: what each
/// entry it can be holds. `None` if it can be none.
pub(crate) fn value_at(members: &[Vec<Entry>], key: &Ty) -> Option<Ty> {
    let values: Vec<Ty> = members
        .iter()
        .flat_map(|entries| {
            entries
                .iter()
                .filter(|entry| may_be_among(key, entry, entries))
        })
        .map(|entry| entry.value.clone())
        .collect();
    (!values.is_empty()).then(|| Ty::union(values))
}

/// A field a merge replaces with a value whose type does not fit its type
/// widened: how it is shown, the type it had widened, the replacement's,
/// and whether it is certainly replaced.
pub(crate) struct Unfit {
    pub(crate) shown: String,
    pub(crate) widened: Ty,
    pub(crate) value: Ty,
    pub(crate) certain: bool,
}

/// The object types a value of type `ty` is, as `merge` sees them: a type
/// parameter as a spread of itself, which keeps every field its value has.
fn merge_members(ty: &Ty) -> Option<Vec<ObjectTy>> {
    let mut found = Vec::new();
    for member in ty.unfold().members().iter() {
        match member.unfold() {
            Ty::Var(var) if var.bound().operational().is_object() => {
                found.push(ObjectTy::spreading(vec![member.clone()], Vec::new()));
            }
            Ty::Never | Ty::Error => {}
            other => {
                for object in object_members(other)? {
                    found.push((*object).clone());
                }
            }
        }
    }
    Some(found)
}

/// What `base.merge(given)` gives, as `{ ...base; ...given }` does: each of
/// `given`'s fields replaces `base`'s, and must fit its type widened; a
/// field `given`'s types for other fields may replace keeps its place, at
/// both types; and a type parameter's value in `given` may replace any of
/// `base`'s fields. Each field replaced with a value that does not fit is
/// added to `unfit`. `None` if either can be something other than an
/// object.
pub(crate) fn merged(base: &Ty, given: &Ty, unfit: &mut Vec<Unfit>) -> Option<Ty> {
    let bases = merge_members(base)?;
    let givens = merge_members(given)?;
    let mut made = Vec::new();
    for base in &bases {
        for given in &givens {
            made.push(merge_objects(base, given, unfit, &mut |_, given| {
                given.clone()
            }));
        }
    }
    Some(Ty::union(made))
}

/// `base` merged with `given`, where `both` gives the type of a field both
/// list, from `base`'s and `given`'s.
fn merge_objects(
    base: &ObjectTy,
    given: &ObjectTy,
    unfit: &mut Vec<Unfit>,
    both: &mut dyn FnMut(&Ty, &Ty) -> Ty,
) -> Ty {
    let mut spreads = base.spreads().to_vec();
    spreads.extend(given.spreads().iter().cloned());
    let mut rests = base.rests().to_vec();
    rests.extend(given.rests().iter().cloned());
    // A type parameter's value may replace any field with anything.
    if !given.spreads().is_empty() {
        return Ty::Object(Arc::new(ObjectTy::keyed(
            spreads,
            given.fields().to_vec(),
            given.keyed_fields().to_vec(),
            given.rests().to_vec(),
        )));
    }
    let mut check = |shown: String, own: &Ty, value: &Ty, certain: bool| {
        if !value.fits(&own.widen()) {
            unfit.push(Unfit {
                shown,
                widened: own.widen(),
                value: value.clone(),
                certain,
            });
        }
    };
    let mut fields: Vec<(Arc<str>, Ty)> = Vec::new();
    for (name, own) in base.fields() {
        let shown = crate::expr::quoted(name);
        // What a field both list becomes must fit the base's type widened,
        // as a spread's replacement must.
        let ty = match given.field(name) {
            Some((_, value)) => {
                let made = both(own, value);
                check(shown, own, &made, true);
                made
            }
            None => {
                let literal = Ty::Literal(Literal::String(name.clone()));
                match crate::ty::replaced_by_rests(given.rests(), &literal) {
                    Some(value) => {
                        check(shown, own, &value, false);
                        Ty::union([own.clone(), value])
                    }
                    None => own.clone(),
                }
            }
        };
        fields.push((name.clone(), ty));
    }
    for (name, value) in given.fields() {
        if base.field(name).is_none() {
            fields.push((name.clone(), value.clone()));
        }
    }
    let mut keyed: Vec<(Ty, Ty)> = Vec::new();
    for (key, own) in base.keyed_fields() {
        let shown = format!("`[{key}]`");
        let ty = match given.keyed_field(key) {
            Some(value) => {
                let made = both(own, value);
                check(shown, own, &made, true);
                made
            }
            None => match crate::ty::replaced_by_rests(given.rests(), key) {
                Some(value) => {
                    check(shown, own, &value, false);
                    Ty::union([own.clone(), value])
                }
                None => own.clone(),
            },
        };
        keyed.push((key.clone(), ty));
    }
    for (key, value) in given.keyed_fields() {
        if base.keyed_field(key).is_none() {
            keyed.push((key.clone(), value.clone()));
        }
    }
    Ty::Object(Arc::new(ObjectTy::keyed(
        base.spreads().to_vec(),
        fields,
        keyed,
        rests,
    )))
}

/// What `base.mergeDeep(given)` gives: as [`merged`], but where both list a
/// field and both its values may be plain objects, those are merged in
/// turn. A pair of types already being merged, as in a type that refers to
/// itself, gives `Object` there.
pub(crate) fn merged_deep(base: &Ty, given: &Ty, unfit: &mut Vec<Unfit>) -> Option<Ty> {
    let bases = merge_members(base)?;
    let givens = merge_members(given)?;
    let mut active: Vec<(Ty, Ty)> = Vec::new();
    let mut made = Vec::new();
    for base in &bases {
        for given in &givens {
            made.push(merge_objects(base, given, unfit, &mut |own, value| {
                deep_field(own, value, &mut active)
            }));
        }
    }
    Some(Ty::union(made))
}

/// Whether every value of `ty` is a plain object, which `mergeDeep` merges
/// into: not a value of a distinct type or an enum's member.
fn plain_object(ty: &Ty) -> Option<Arc<ObjectTy>> {
    match ty.unfold() {
        Ty::Object(object) => Some(object.clone()),
        _ => None,
    }
}

/// The type of a field both sides of a `mergeDeep` list, of type `own` and
/// `value`: each member of `value` that is a plain object merged with each
/// member of `own` that is one too, and otherwise `value`'s member.
fn deep_field(own: &Ty, value: &Ty, active: &mut Vec<(Ty, Ty)>) -> Ty {
    let pair = (own.clone(), value.clone());
    if active.contains(&pair) {
        return crate::ty::every_object();
    }
    active.push(pair);
    let mut made = Vec::new();
    for given in value.unfold().members().iter() {
        let Some(given_object) = plain_object(given) else {
            made.push(given.clone());
            continue;
        };
        for mine in own.unfold().members().iter() {
            match plain_object(mine) {
                Some(mine_object) => made.push(merge_objects(
                    &mine_object,
                    &given_object,
                    &mut Vec::new(),
                    &mut |own, value| deep_field(own, value, active),
                )),
                None => made.push(given.clone()),
            }
        }
    }
    active.pop();
    Ty::union(made)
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
