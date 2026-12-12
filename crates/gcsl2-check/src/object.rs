//! The fields an object type describes, as the methods of every object
//! see them. See `docs/design/object-methods.md`.

use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::Ty;
use crate::ty::{DeclId, Literal, ObjectTy, Scalar, SharedType};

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
    present: bool,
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
    let mut found = Vec::with_capacity(object.fields().len() + object.keyed_fields().len());
    entries_into(object, &mut found, &mut Vec::new());
    if found.len() < 2 {
        return found;
    }
    // A listed field replaces an earlier one in its own position. A
    // type for other fields neither shadows nor is shadowed. Collect in
    // spread order first, then keep only the last listing of each key.
    let mut seen = HashSet::new();
    let mut other = Vec::new();
    let mut keep = Vec::with_capacity(found.len());
    for entry in found.iter().rev() {
        let retain = !entry.present
            || match Scalar::of(&entry.key) {
                Some(key) => seen.insert(key),
                None if other.contains(&&entry.key) => false,
                None => {
                    other.push(&entry.key);
                    true
                }
            };
        keep.push(retain);
    }
    found.retain(|_| keep.pop().expect("one decision per entry"));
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

/// The object types on which a method is called. Only enumerate fields
/// and infer unions when the method needs them. In particular, checking
/// `packages.has("curl")` needs only a lookup in each plain object.
#[derive(Default)]
pub(crate) struct Receiver {
    objects: Vec<Arc<ObjectTy>>,
    entries: OnceCell<Vec<Vec<Entry>>>,
}

impl Receiver {
    pub(crate) fn of(ty: &Ty) -> Option<Self> {
        Some(Self {
            objects: object_members(ty)?,
            entries: OnceCell::new(),
        })
    }

    fn members(&self) -> &[Vec<Entry>] {
        self.entries
            .get_or_init(|| self.objects.iter().map(|member| entries(member)).collect())
    }

    fn all(&self) -> impl Iterator<Item = &Entry> {
        self.members().iter().flatten()
    }

    pub(crate) fn keys(&self) -> Ty {
        Ty::union(self.all().map(|entry| entry.key.clone()))
    }

    pub(crate) fn values(&self) -> Ty {
        Ty::union(self.all().map(|entry| entry.value.clone()))
    }

    /// One pair type per entry, so each key keeps its value's type.
    pub(crate) fn pairs(&self) -> Ty {
        Ty::union(
            self.all()
                .map(|entry| Ty::Tuple(Arc::from([entry.key.clone(), entry.value.clone()]))),
        )
    }

    /// Warn only for literals (including `none`) absent in every member.
    pub(crate) fn never_has(&self, key: &Ty) -> bool {
        let Some(scalar) = Scalar::of(key) else {
            return false;
        };
        if self.objects.iter().all(|object| object.is_plain()) {
            return match scalar {
                Scalar::Literal(Literal::String(name)) => self
                    .objects
                    .iter()
                    .all(|object| object.field(name).is_none()),
                _ => true,
            };
        }
        !self.all().any(|entry| may_be(key, entry))
    }

    /// The value types of all fields this key could name.
    pub(crate) fn value_at(&self, key: &Ty) -> Option<Ty> {
        if let Some(scalar) = Scalar::of(key)
            && self.objects.iter().all(|object| object.is_plain())
        {
            let Scalar::Literal(Literal::String(name)) = scalar else {
                return None;
            };
            let mut values = self
                .objects
                .iter()
                .filter_map(|object| object.last_field(name).cloned())
                .peekable();
            values.peek()?;
            return Some(Ty::union(values));
        }
        let mut values = self
            .members()
            .iter()
            .flat_map(|entries| {
                entries
                    .iter()
                    .filter(|entry| may_be_among(key, entry, entries))
            })
            .map(|entry| entry.value.clone())
            .peekable();
        values.peek()?;
        Some(Ty::union(values))
    }

    /// Apply a method to each member separately, preserving the order of
    /// its entries. A method may drop fields or change their value types,
    /// but never introduces a second present field with the same key.
    fn transform(&self, each: impl Fn(&Entry, &[Entry]) -> Option<Entry>) -> Ty {
        Ty::union(
            self.members()
                .iter()
                .map(|entries| object_of(entries.iter().filter_map(|entry| each(entry, entries)))),
        )
    }

    pub(crate) fn filtered(&self) -> Ty {
        self.transform(|entry, _| {
            Some(Entry {
                present: false,
                ..entry.clone()
            })
        })
    }

    pub(crate) fn mapped_values(&self, value: &Ty) -> Ty {
        self.transform(|entry, _| {
            Some(Entry {
                value: value.clone(),
                ..entry.clone()
            })
        })
    }

    /// A literal selection is a membership test for each listed field.
    /// Wider keys and types for other fields need intersections instead.
    pub(crate) fn selected(&self, method: Method, keys: &[Ty]) -> Ty {
        debug_assert!(matches!(method, Method::Pick | Method::Omit));
        let indexed = if keys.len() >= 16 {
            keys.iter().map(Scalar::of).collect::<Option<HashSet<_>>>()
        } else {
            None
        };
        self.transform(|entry, entries| {
            if entry.present
                && let (Some(index), Some(key)) = (&indexed, Scalar::of(&entry.key))
            {
                return (index.contains(&key) == (method == Method::Pick)).then(|| entry.clone());
            }
            if method == Method::Pick {
                picked(entry, entries, keys)
            } else {
                omitted(entry, keys)
            }
        })
    }
}

/// Methods that generate keys (`mapKeys`, `group`, `keyed`, `toObject`)
/// can describe the pairs they produce but cannot promise any are present.
pub(crate) fn from_pairs(pairs: Vec<(Ty, Ty)>) -> Ty {
    Ty::Object(Arc::new(ObjectTy::keyed(vec![], vec![], vec![], pairs)))
}

/// The object type of `entries`: each present one a field, named if its
/// key is a string, and each other a type for other fields, which may be
/// absent. Present fields come from a single member of a receiver,
/// whose shadowed fields `entries` has already removed.
fn object_of(entries: impl IntoIterator<Item = Entry>) -> Ty {
    let mut fields: Vec<(Arc<str>, Ty)> = Vec::new();
    let mut keyed: Vec<(Ty, Ty)> = Vec::new();
    let mut rests: Vec<(Ty, Ty)> = Vec::new();
    for entry in entries {
        match (entry.key, entry.present) {
            (Ty::Literal(Literal::String(name)), true) => fields.push((name, entry.value)),
            (key @ (Ty::Literal(_) | Ty::None), true) => keyed.push((key, entry.value)),
            (key, _) => rests.push((key, entry.value)),
        }
    }
    Ty::Object(Arc::new(ObjectTy::keyed(Vec::new(), fields, keyed, rests)))
}

/// Whether a key of type `key` can be one of `entry`'s.
fn may_be(key: &Ty, entry: &Entry) -> bool {
    if let (Some(a), Some(b)) = (Scalar::of(key), Scalar::of(&entry.key)) {
        return a == b;
    }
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

/// `pick` keeps a listed field if a key may name it, and requires it if
/// a key certainly does. A type for other fields keeps only matching keys.
fn picked(entry: &Entry, entries: &[Entry], keys: &[Ty]) -> Option<Entry> {
    let mut matching = keys
        .iter()
        .filter(|key| may_be_among(key, entry, entries))
        .peekable();
    matching.peek()?;
    if entry.present {
        Some(Entry {
            present: matching.any(|key| certainly(key, entry)),
            ..entry.clone()
        })
    } else {
        Some(Entry {
            key: Ty::union(matching.map(|key| key.intersect(&entry.key))),
            value: entry.value.clone(),
            present: false,
        })
    }
}

/// What `omit` gives: each field a key is certainly is left out, and one
/// a key may be is kept, but may be absent.
fn omitted(entry: &Entry, keys: &[Ty]) -> Option<Entry> {
    if entry.present && keys.iter().any(|key| certainly(key, entry)) {
        return None;
    }
    Some(Entry {
        present: entry.present && !keys.iter().any(|key| may_be(key, entry)),
        ..entry.clone()
    })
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
/// The result is a simplified union. Repeating an alias on either side
/// would only produce the same rows and the same diagnostics again.
fn merge_members(ty: &Ty) -> Option<Vec<Arc<ObjectTy>>> {
    let mut found = Vec::new();
    for member in ty.test_members().iter() {
        match member {
            Ty::Var(var) if var.bound().operational().is_object() => {
                found.push(Arc::new(ObjectTy::spreading(
                    vec![member.clone()],
                    Vec::new(),
                )));
            }
            Ty::Never | Ty::Error => {}
            Ty::Object(object) => found.push(object.clone()),
            other => found.extend(object_members(other)?),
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
    merge(base, given, unfit, false)
}

/// As [`merged`], merging plain objects on both sides in turn. Check
/// replacements at the field being changed. A merged object fitting a
/// different arm of a union does not make a replacement valid.
pub(crate) fn merged_deep(base: &Ty, given: &Ty, unfit: &mut Vec<Unfit>) -> Option<Ty> {
    merge(base, given, unfit, true)
}

fn merge(base: &Ty, given: &Ty, unfit: &mut Vec<Unfit>, deep: bool) -> Option<Ty> {
    let bases = merge_members(base)?;
    let givens = merge_members(given)?;
    let mut walk = Merge {
        unfit,
        deep,
        active: Vec::new(),
        complete: HashMap::new(),
        cutoffs: 0,
        failures: 0,
    };
    let mut made = Vec::new();
    for base in &bases {
        for given in &givens {
            made.push(walk.objects(base, given));
        }
    }
    Some(Ty::union(made))
}

/// Local to a single call, so that checking another call cannot reuse
/// either its declarations or its diagnostics.
struct Merge<'a> {
    unfit: &'a mut Vec<Unfit>,
    deep: bool,
    active: Vec<(Ty, Ty)>,
    // Both types belong to the input graphs, including any expanded
    // alias payloads. Never key on temporary types from a rest.
    complete: HashMap<(SharedType, SharedType), (Ty, bool)>,
    cutoffs: usize,
    failures: usize,
}

impl Merge<'_> {
    /// A field listed on both sides, or one the right side might replace
    /// through a type for other fields.
    fn field(&mut self, own: &Ty, value: &Ty, certain: bool, show: impl FnOnce() -> String) -> Ty {
        let key = if self.deep && certain {
            SharedType::for_merge(own).zip(SharedType::for_merge(value))
        } else {
            None
        };
        if let Some((made, failed)) = key.as_ref().and_then(|key| self.complete.get(key)) {
            // The first path already names the bad replacement. Its
            // parents still need to suppress their cascading errors.
            self.failures += usize::from(*failed);
            return made.clone();
        }
        let cutoffs = self.cutoffs;
        let failures = self.failures;
        let start = self.unfit.len();
        let made = if self.deep && certain {
            self.deep_field(own, value)
        } else {
            value.clone()
        };
        if self.failures != failures {
            // Report the offending fields, not another error for every
            // object that holds them.
            let container = show();
            for error in &mut self.unfit[start..] {
                error.shown.push_str(" in ");
                error.shown.push_str(&container);
            }
        } else {
            let widened = own.widen();
            if !made.fits(&widened) {
                self.failures += 1;
                self.unfit.push(Unfit {
                    shown: show(),
                    widened,
                    value: made.clone(),
                    certain,
                });
            }
        }
        if let Some(key) = key
            && self.cutoffs == cutoffs
        {
            self.complete
                .insert(key, (made.clone(), self.failures != failures));
        }
        made
    }

    fn objects(&mut self, base: &ObjectTy, given: &ObjectTy) -> Ty {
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
        let mut fields: Vec<(Arc<str>, Ty)> = Vec::new();
        for (name, own) in base.fields() {
            let show = || crate::expr::quoted(name);
            // What a field both list becomes must fit the base's type widened,
            // as a spread's replacement must.
            let ty = match given.field(name) {
                Some((_, value)) => self.field(own, value, true, show),
                None => {
                    let literal = Ty::Literal(Literal::String(name.clone()));
                    match crate::ty::replaced_by_rests(given.rests(), &literal) {
                        Some(value) => {
                            self.field(own, &value, false, show);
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
            let show = || format!("`[{key}]`");
            let ty = match given.keyed_field(key) {
                Some(value) => self.field(own, value, true, show),
                None => match crate::ty::replaced_by_rests(given.rests(), key) {
                    Some(value) => {
                        self.field(own, &value, false, show);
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

    /// One merge per pair of shared types. A repeated pair on the
    /// current path gives Object. A result that relied on that cutoff
    /// might differ on another path, so only remember independent answers.
    fn deep_field(&mut self, own: &Ty, value: &Ty) -> Ty {
        let pair = (own.clone(), value.clone());
        if self.active.contains(&pair) {
            self.cutoffs += 1;
            return crate::ty::every_object();
        }
        let start = self.unfit.len();
        self.active.push(pair);
        let mut made = Vec::new();
        let mine = own.test_members();
        let theirs = value.test_members();
        for given in theirs.iter() {
            let Ty::Object(given_object) = given.unfold() else {
                made.push(given.clone());
                continue;
            };
            for member in mine.iter() {
                match member.unfold() {
                    Ty::Object(mine_object) => made.push(self.objects(mine_object, given_object)),
                    _ => made.push(given.clone()),
                }
            }
        }
        self.active.pop();
        let result = Ty::union(made);
        // The wording depends on the written alternatives, even if we
        // already checked a repeated one above.
        if self.unfit.len() > start && (own.has_multiple_members() || value.has_multiple_members())
        {
            for error in &mut self.unfit[start..] {
                error.certain = false;
            }
        }
        result
    }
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
        found.push(Entry {
            key,
            value: value.clone(),
            present: true,
        });
    }
    for (key, value) in object.keyed_fields() {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn name(key: &str) -> Ty {
        Ty::Literal(Literal::String(key.into()))
    }

    #[test]
    fn spreads_keep_last_listing_in_order_and_do_not_shadow_rest_types() {
        let spread = ObjectTy::keyed(
            vec![],
            vec![("x".into(), Ty::Int), ("y".into(), Ty::String)],
            vec![(Ty::None, Ty::Int)],
            vec![(name("x"), Ty::Float)],
        );
        let object = ObjectTy::keyed(
            vec![Ty::Object(Arc::new(spread))],
            vec![
                ("x".into(), Ty::Bool),
                ("z".into(), Ty::Int),
                ("x".into(), Ty::Bytes),
            ],
            vec![(Ty::None, Ty::String)],
            vec![(name("x"), Ty::Range)],
        );
        let receiver = Receiver::of(&Ty::Object(Arc::new(object))).unwrap();
        let field = |key, value, present| Entry {
            key,
            value,
            present,
        };
        assert_eq!(
            receiver.members()[0],
            [
                field(name("y"), Ty::String, true),
                field(name("x"), Ty::Float, false),
                field(name("z"), Ty::Int, true),
                field(name("x"), Ty::Bytes, true),
                field(Ty::None, Ty::String, true),
                field(name("x"), Ty::Range, false),
            ]
        );
        assert_eq!(receiver.value_at(&name("x")), Some(Ty::Bytes));
    }

    #[test]
    fn literal_get_uses_the_last_listing_without_enumerating_plain_records() {
        for count in [0, 30, 31, 32, 99] {
            let mut fields = vec![("name".into(), Ty::Int)];
            fields.extend((0..count).map(|i| (format!("field{i}").into(), Ty::Bool)));
            fields.push(("name".into(), Ty::String));
            let row = Arc::new(ObjectTy::new(fields));
            assert_eq!(row.field("name"), Some((0, &Ty::Int)));
            let receiver = Receiver::of(&Ty::Object(row)).unwrap();
            assert_eq!(receiver.value_at(&name("name")), Some(Ty::String));
            assert_eq!(receiver.value_at(&name("a")), None);
            assert_eq!(receiver.value_at(&name("z")), None);
            assert_eq!(receiver.value_at(&Ty::None), None);
            assert!(receiver.entries.get().is_none());
        }
    }

    #[test]
    fn indexed_selections_match_direct_checks_with_optional_and_non_name_keys() {
        let object = ObjectTy::keyed(
            vec![],
            vec![("x".into(), Ty::Int), ("y".into(), Ty::Bool)],
            vec![(Ty::None, Ty::Float)],
            vec![(Ty::String, Ty::Bytes)],
        );
        let receiver = Receiver::of(&Ty::Object(Arc::new(object))).unwrap();
        for keys in [
            vec![Ty::None, name("x"), name("z")],
            vec![name("y"), name("x")],
            vec![name("y"), Ty::String],
        ] {
            let repeated: Vec<_> = keys.iter().cycle().take(24).cloned().collect();
            for method in [Method::Pick, Method::Omit] {
                assert_eq!(
                    receiver.selected(method, &repeated),
                    receiver.selected(method, &keys)
                );
            }
        }
    }

    #[test]
    fn plain_union_membership_uses_each_index_and_only_warns_on_literals() {
        let row = |key: &str| Ty::Object(Arc::new(ObjectTy::new(vec![(key.into(), Ty::Bool)])));
        let receiver = Receiver::of(&Ty::union([row("x"), row("y")])).unwrap();
        assert!(!receiver.never_has(&name("x")));
        assert!(!receiver.never_has(&name("y")));
        assert!(!receiver.never_has(&Ty::String));
        assert!(receiver.never_has(&name("z")));
        assert!(receiver.never_has(&Ty::None));
        assert!(receiver.entries.get().is_none());
    }
}
