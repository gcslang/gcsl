//! Building unions while preserving the first surviving member and the
//! source locations of its fields. A written union keeps all members.
//! For an inferred union we first join implicit enum members, then
//! simplify literals and use structural fitting on candidate holders.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::{
    Literal, NamedTy, ObjectTy, Origins, Scalar, Ty, merge_origins, same_fields, same_member,
};

/// Small unions use direct comparisons to avoid the cost of an index.
const INDEX_THRESHOLD: usize = 16;

impl Ty {
    /// The union of `members`, simplified: nested unions are flattened,
    /// `Never` and repeats are dropped, and so is any member that fits
    /// inside another, where an object only fits inside one with the same
    /// fields. A union with an error in it is an error.
    ///
    /// Literal types are told apart by hashing, so a union of thousands of
    /// literals, as a long list literal's items make, is quick to build.
    pub fn union(members: impl IntoIterator<Item = Ty>) -> Ty {
        // A field read or conversion often has just one possible source.
        // A single written union still needs simplification (for example
        // `"debug" | String`), but any other lone member is the answer.
        let mut members = members
            .into_iter()
            .filter(|ty| !matches!(ty, Ty::Never))
            .peekable();
        let mut flat = Vec::new();
        match members.next() {
            None => return Ty::Never,
            Some(Ty::Error) => return Ty::Error,
            Some(Ty::Union(items)) => flat.extend(items.iter().cloned()),
            Some(only) if members.peek().is_none() => return only,
            Some(first) => flat.push(first),
        }
        for member in members {
            match member {
                Ty::Union(inner) => flat.extend(inner.iter().cloned()),
                Ty::Error => return Ty::Error,
                other => flat.push(other),
            }
        }
        Self::simplified(flat)
    }

    fn simplified(flat: Vec<Ty>) -> Ty {
        let flat = join_implicit(flat);
        if flat.len() >= INDEX_THRESHOLD && (disjoint_records(&flat) || disjoint_tuples(&flat)) {
            return Ty::Union(flat.into());
        }
        // Literals once each; other members compared with each other.
        let mut literals: Vec<(usize, Ty)> = Vec::new();
        let mut seen: HashSet<Literal> = HashSet::new();
        let mut others: Vec<(usize, Ty)> = Vec::new();
        for (index, member) in flat.into_iter().enumerate() {
            match member {
                Ty::Literal(literal) => {
                    if seen.insert(literal.clone()) {
                        literals.push((index, Ty::Literal(literal)));
                    }
                }
                other => others.push((index, other)),
            }
        }
        // `true | false` is `Bool`.
        if seen.contains(&Literal::Bool(true)) && seen.contains(&Literal::Bool(false)) {
            let at = literals
                .iter()
                .find(|(_, ty)| matches!(ty, Ty::Literal(Literal::Bool(_))))
                .map_or(0, |(index, _)| *index);
            others.push((at, Ty::Bool));
        }
        RecordIndex::new(&others).simplify(&mut others);
        // A dependency list may mix thousands of literal names with
        // records or tuples. Neither can hold a scalar literal. An object
        // with a spread can stand for its type parameter, so keep those
        // alongside aliases and other potential holders.
        if literals.len() >= INDEX_THRESHOLD && others.len() >= INDEX_THRESHOLD {
            let holders: Vec<_> = others
                .iter()
                .filter_map(|(_, ty)| match ty {
                    Ty::Object(row) if row.spreads().is_empty() => None,
                    Ty::Tuple(_) | Ty::List(_) | Ty::None => None,
                    _ => Some(ty),
                })
                .collect();
            literals.retain(|(_, ty)| !holders.iter().any(|other| ty.fits_strictly(other)));
        } else {
            literals.retain(|(_, ty)| !others.iter().any(|(_, other)| ty.fits_strictly(other)));
        }
        let mut kept = others;
        kept.extend(literals);
        kept.sort_by_key(|(index, _)| *index);
        let mut kept: Vec<Ty> = kept.into_iter().map(|(_, ty)| ty).collect();
        match kept.len() {
            0 => Ty::Never,
            1 => kept.pop().expect("one member"),
            _ => Ty::Union(kept.into()),
        }
    }

    /// The union of `members` as written: nested unions are flattened, and
    /// nothing else is simplified, so that the type is shown as written. A
    /// union with an error in it is an error.
    pub fn written_union(members: impl IntoIterator<Item = Ty>) -> Ty {
        let mut flat: Vec<Ty> = Vec::new();
        for member in members {
            match member {
                Ty::Union(inner) => flat.extend(inner.iter().cloned()),
                Ty::Error => return Ty::Error,
                other => flat.push(other),
            }
        }
        match flat.len() {
            0 => Ty::Never,
            1 => flat.pop().expect("one member"),
            _ => Ty::Union(flat.into()),
        }
    }
}

/// `object.entries()` produces key/value pairs. Distinct first items
/// rule out a fit in either direction, whatever the value types.
fn disjoint_tuples(members: &[Ty]) -> bool {
    let mut keys = HashSet::new();
    members.iter().all(|member| {
        let Ty::Tuple(items) = member else {
            return false;
        };
        items
            .first()
            .and_then(Scalar::of)
            .is_some_and(|key| keys.insert(key))
    })
}

/// If a named field has a different literal in every row, none of the
/// records can absorb another. No sorting or origin merging is needed.
/// Inspect columns in place. Check a candidate's earlier fields only
/// after it separates all rows, keeping the work linear in their width.
fn disjoint_records(members: &[Ty]) -> bool {
    let Some(Ty::Object(first)) = members.first() else {
        return false;
    };
    let mut values = HashSet::new();
    for (index, (name, ty)) in first.fields().iter().enumerate() {
        if !matches!(ty, Ty::Literal(_)) {
            continue;
        }
        values.clear();
        if members.iter().all(|member| {
            let Ty::Object(object) = member else {
                return false;
            };
            let Some((field, Ty::Literal(value))) = object.fields().get(index) else {
                return false;
            };
            object.is_plain() && field == name && values.insert(value)
        }) {
            // Structural fitting looks up the *first* field of this name.
            // If any row would read another column, use ordinary fitting.
            return index == 0
                || members.iter().all(|member| {
                    let Ty::Object(row) = member else {
                        return false;
                    };
                    !row.fields()[..index]
                        .iter()
                        .any(|(earlier, _)| earlier == name)
                });
        }
    }
    false
}

/// Candidate holders for records with the same literal discriminants.
/// Both lists are in source order so the earliest surviving holder gets
/// the field origins of a dropped row.
#[derive(Default)]
struct RecordGroup {
    all: Vec<usize>,
    wider: Vec<usize>,
}

/// Two literal records can absorb one another only if their fields and
/// values agree in any order. Literal tuples require the same order.
/// Keep the first such member. With many wider records, also partition
/// the search by the fields that are *always* discriminants.
#[derive(Default)]
struct RecordIndex {
    rows: Vec<RecordRow>,
    groups: Vec<RecordGroup>,
}

struct RecordRow {
    /// First equivalent row, including this one. Absent for wider types.
    first: Option<usize>,
    /// The bucket of possible holders. Zero for an unpartitioned union.
    group: usize,
}

/// Discriminants whose strict fitting is equality. Plain nested records
/// ignore field order, tuples keep item order. Inspect only one level of
/// small composite fields so repeated references to a large shared type
/// don't expand it into a key for every row.
#[derive(PartialEq, Eq, Hash)]
enum Discriminant<'a> {
    Scalar(Scalar<'a>),
    Record(Vec<(&'a str, Scalar<'a>)>),
    Tuple(Vec<Scalar<'a>>),
    Ignored,
}

impl ObjectTy {
    /// Equal receivers have the same field order and discriminants.
    /// Full equality in each bucket resolves wider fields, definitions
    /// and the order of nested fields.
    pub(crate) fn receiver_key(&self) -> impl Eq + std::hash::Hash + '_ {
        self.fields
            .iter()
            .map(|(name, ty)| (name, Discriminant::of(ty).unwrap_or(Discriminant::Ignored)))
            .collect::<Vec<_>>()
    }
}

impl<'a> Discriminant<'a> {
    fn of(ty: &'a Ty) -> Option<Self> {
        const MAX_ITEMS: usize = 32;
        match ty {
            Ty::Object(row)
                if row.is_plain()
                    && row.definitions.is_empty()
                    && row.fields.len() <= MAX_ITEMS =>
            {
                let mut fields = Vec::with_capacity(row.fields.len());
                for (name, ty) in &row.fields {
                    fields.push((&**name, Scalar::of(ty)?));
                }
                sort_record(&mut fields)?;
                Some(Self::Record(fields))
            }
            Ty::Tuple(items) if items.len() <= MAX_ITEMS => Some(Self::Tuple(
                items.iter().map(Scalar::of).collect::<Option<_>>()?,
            )),
            _ => Scalar::of(ty).map(Self::Scalar),
        }
    }
}

/// A repeated field name prevents inferring equal shapes from strict
/// fitting, since lookup resolves it to the first occurrence.
fn sort_record<T>(fields: &mut [(&str, T)]) -> Option<()> {
    fields.sort_unstable_by_key(|&(name, _)| name);
    (!fields.windows(2).any(|pair| pair[0].0 == pair[1].0)).then_some(())
}

impl RecordIndex {
    fn new(members: &[(usize, Ty)]) -> Self {
        if members.len() < INDEX_THRESHOLD
            || !members
                .iter()
                .any(|(_, ty)| matches!(ty, Ty::Object(_) | Ty::Tuple(_)))
        {
            return Self::default();
        }
        let (mut rows, wider) = Self::first_occurrences(members);
        if wider >= INDEX_THRESHOLD
            && let Some(ids) = Self::partition(members)
        {
            for (row, id) in rows.iter_mut().zip(ids) {
                row.group = id;
            }
        }
        let mut groups = Vec::new();
        for (i, row) in rows.iter().enumerate() {
            if row.group == groups.len() {
                groups.push(RecordGroup::default());
            }
            if wider > 0 {
                groups[row.group].all.push(i);
            }
            // Only exact rows consult the separate list of wider holders.
            if wider < members.len() && row.first.is_none() {
                groups[row.group].wider.push(i);
            }
        }
        Self { rows, groups }
    }

    /// Release exact keys before building any secondary index.
    fn first_occurrences(members: &[(usize, Ty)]) -> (Vec<RecordRow>, usize) {
        let mut records = HashMap::new();
        let mut tuples = HashMap::new();
        let mut rows = Vec::with_capacity(members.len());
        let mut wider = 0;
        for (i, (_, ty)) in members.iter().enumerate() {
            let first = match ty {
                Ty::Tuple(_) => Discriminant::of(ty).map(|key| *tuples.entry(key).or_insert(i)),
                _ => Self::key(ty, None).map(|key| *records.entry(key).or_insert(i)),
            };
            wider += usize::from(first.is_none());
            rows.push(RecordRow { first, group: 0 });
        }
        (rows, wider)
    }

    /// Without a mask, accept only exact literal rows. With one, ignore
    /// definitions and the values of masked fields. Fitting checks them.
    fn key<'a>(
        ty: &'a Ty,
        mask: Option<&HashSet<&str>>,
    ) -> Option<Vec<(&'a str, Discriminant<'a>)>> {
        let Ty::Object(row) = ty else { return None };
        if !row.is_plain() || (mask.is_none() && !row.definitions.is_empty()) {
            return None;
        }
        let mut key = Vec::with_capacity(row.fields.len());
        for (name, ty) in &row.fields {
            let value = if mask.is_some_and(|wide| wide.contains(&**name)) {
                Discriminant::Ignored
            } else {
                Discriminant::of(ty)?
            };
            key.push((&**name, value));
        }
        sort_record(&mut key)?;
        Some(key)
    }

    /// Strict fitting between plain records requires the same field names.
    /// For a name that holds only discriminants, these must agree as well.
    /// Disregard a column as soon as *any* row has a wider type there. Even
    /// an alias, an error or a nested object can then use ordinary fitting.
    fn partition(members: &[(usize, Ty)]) -> Option<Vec<usize>> {
        let mut wide = HashSet::new();
        for (_, ty) in members {
            if matches!(ty, Ty::None) {
                continue;
            }
            let Ty::Object(row) = ty else { return None };
            if !row.is_plain() {
                return None;
            }
            for (name, value) in &row.fields {
                if Discriminant::of(value).is_none() {
                    wide.insert(&**name);
                }
            }
        }
        let mut by_key = HashMap::new();
        let mut group = Vec::with_capacity(members.len());
        for (_, ty) in members {
            // Neither a plain object nor `none` can absorb the other.
            let key = match ty {
                Ty::None => None,
                _ => Some(Self::key(ty, Some(&wide))?),
            };
            let next = by_key.len();
            group.push(*by_key.entry(key).or_insert(next));
        }
        Some(group)
    }

    /// A later identical row cannot absorb the first and will itself
    /// be dropped. When placing origins, a surviving first row must also
    /// precede every other possible holder, or it too would have dropped.
    fn find(&self, index: usize, len: usize, matches: impl Fn(usize) -> bool) -> Option<usize> {
        let Some(row) = self.rows.get(index) else {
            return (0..len).find(|&i| matches(i));
        };
        let group = &self.groups[row.group];
        if let Some(first) = row.first {
            std::iter::once(first)
                .chain(group.wider.iter().copied())
                .find(|&i| matches(i))
        } else {
            group.all.iter().copied().find(|&i| matches(i))
        }
    }

    /// Simplifies the nonliteral members in place. Keep original indices
    /// until every dropped row has contributed its field origins.
    fn simplify(&self, members: &mut Vec<(usize, Ty)>) {
        let mut absorbed = Vec::with_capacity(members.len());
        for (position, (_, member)) in members.iter().enumerate() {
            // Drop a member that fits inside another, keeping the first of
            // two equal ones.
            let holder = self.find(position, members.len(), |i| {
                let other = &members[i].1;
                i != position
                    && member.fits_strictly(other)
                    && (!other.fits_strictly(member) || i < position)
            });
            absorbed.push(holder.is_some());
        }
        // Where a dropped object's fields were written is where those of
        // the object that holds it could have been.
        let mut placed: HashMap<usize, Vec<Origins>> = HashMap::new();
        for (position, &dropped) in absorbed.iter().enumerate() {
            let member = &members[position].1;
            let Ty::Object(object) = member else { continue };
            let Some(origins) = object.origins() else {
                continue;
            };
            if !dropped {
                continue;
            }
            let index = self.find(position, members.len(), |i| {
                !absorbed[i]
                    && matches!(members[i].1, Ty::Object(_))
                    && member.fits_strictly(&members[i].1)
            });
            if let Some(i) = index {
                placed.entry(i).or_default().push(origins.clone());
            }
        }
        for (i, sources) in placed {
            let Ty::Object(holder) = &mut members[i].1 else {
                unreachable!()
            };
            let origins = merge_origins(holder.origins().into_iter().chain(&sources));
            Arc::make_mut(holder).set_origins(origins);
        }
        let mut absorbed = absorbed.into_iter();
        members.retain(|_| !absorbed.next().expect("each member was considered"));
    }
}

/// `members`, a union's members, with the members of implicit enums that
/// share a name joined into one, whose fields take the union of their
/// types: where two meet, as the branches of an `if` do, they are one
/// member. Those whose fields have different names are kept apart, and
/// reported where they meet.
fn join_implicit(members: Vec<Ty>) -> Vec<Ty> {
    if !members
        .iter()
        .any(|member| matches!(member, Ty::Named(named) if named.def.is_implicit()))
    {
        return members;
    }
    let mut joined: Vec<Ty> = Vec::with_capacity(members.len());
    for member in members {
        let Ty::Named(named) = &member else {
            joined.push(member);
            continue;
        };
        if !named.def.is_implicit() {
            joined.push(member);
            continue;
        }
        let found = joined.iter().position(|other| {
            matches!(other, Ty::Named(other) if other.def.is_implicit()
                && same_member(&other.def, &named.def)
                && same_fields(other.payload(), named.payload()))
        });
        let Some(index) = found else {
            joined.push(member);
            continue;
        };
        let Ty::Named(other) = &joined[index] else {
            unreachable!("found above");
        };
        let payload = join_payloads(other.payload(), named.payload());
        let joined_member = NamedTy::implicit(other.def.clone(), payload, other.origin);
        joined[index] = Ty::Named(Arc::new(joined_member));
    }
    joined
}

/// Two payloads that [`same_fields`] joins: each field with the union of
/// its types.
fn join_payloads(a: &Ty, b: &Ty) -> Ty {
    match (a, b) {
        (Ty::Object(a), Ty::Object(b)) => Ty::Object(Arc::new(
            ObjectTy::new(
                a.fields
                    .iter()
                    .map(|(name, ty)| {
                        let other = b.field(name).map_or(Ty::Never, |(_, ty)| ty.clone());
                        (name.clone(), Ty::union([ty.clone(), other]))
                    })
                    .collect(),
            )
            .with_origins(merge_origins(a.origins().into_iter().chain(b.origins()))),
        )),
        _ => Ty::union([a.clone(), b.clone()]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ty::tests::{int, object, string};

    #[test]
    fn a_single_source_keeps_its_type_but_simplifies_written_alternatives() {
        let written = Ty::written_union([string("debug"), Ty::String]);
        assert_eq!(Ty::union([Ty::Never, written, Ty::Never]), Ty::String);
        assert_eq!(Ty::union([Ty::Never, int(7), Ty::Never]), int(7));
        assert_eq!(Ty::union([Ty::Never, Ty::Never]), Ty::Never);
        let error = std::iter::once(Ty::Error)
            .chain(std::iter::once_with(|| panic!("evaluated past an error")));
        assert_eq!(Ty::union(error), Ty::Error);
    }

    #[test]
    fn record_union_preserves_discriminants_and_absorbs_covered_rows() {
        let rows: Vec<_> = (0..128)
            .map(|n| {
                object(&[
                    ("group", string("a")),
                    ("key", string(&format!("item-{n}"))),
                ])
            })
            .collect();
        assert_eq!(&*Ty::union(rows.clone()).members(), rows.as_slice());
        let broad = object(&[("group", string("a")), ("key", Ty::String)]);
        assert_eq!(
            Ty::union(rows.iter().cloned().chain([broad.clone()])),
            broad
        );
        assert_eq!(
            Ty::union(rows.iter().chain(&rows).cloned()).members().len(),
            rows.len()
        );
    }

    #[test]
    fn a_shadowed_literal_column_does_not_make_records_disjoint() {
        use crate::facts::SymbolKey;

        // Structural lookup reads the first id. Every row fits the
        // holder whose second id agrees with the first one too.
        for count in [15, 16, 17, 33] {
            let mut rows = Vec::new();
            for i in 0..count {
                let key = SymbolKey::BuiltIn(format!("row-{i}").into());
                let mut row = ObjectTy::new(vec![("id".into(), int(0)), ("id".into(), int(i))]);
                row.set_origins(Some(vec![("id".into(), Arc::from([key]))].into()));
                rows.push(Ty::Object(Arc::new(row)));
            }
            let holder = rows[0].clone();
            rows.rotate_left(1);
            let union = Ty::union(rows);
            assert_eq!(union, holder);
            assert_eq!(union.field_origins("id").len(), count as usize);
        }
    }

    #[test]
    fn a_shadowed_column_in_later_rows_also_requires_structural_fitting() {
        // The apparent discriminant is visible in the first row. Only the
        // final two rows repeat its name, including in wide indexed objects.
        for width in [2, 31, 32, 33, 64] {
            let rows: Vec<_> = (1..=17)
                .map(|i| {
                    let mut fields: Vec<_> = (0..width - 2)
                        .map(|n| (format!("v{n}").into(), int(0)))
                        .collect();
                    let name = if i >= 16 { "id" } else { "tag" };
                    fields.push((name.into(), int(16)));
                    fields.push(("id".into(), int(i)));
                    Ty::Object(Arc::new(ObjectTy::new(fields)))
                })
                .collect();
            assert_eq!(Ty::union(rows.clone()).members().as_ref(), &rows[..16]);
        }
    }

    #[test]
    fn repeated_values_in_every_column_keep_distinct_rows_in_source_order() {
        let rows: Vec<_> = (0..64)
            .map(|n| object(&[("kind", int(n % 8)), ("id", int(n / 8))]))
            .collect();
        let duplicates = (0..64).map(|n| object(&[("id", int(n / 8)), ("kind", int(n % 8))]));
        let actual = Ty::union(rows.iter().cloned().chain(duplicates));
        assert_eq!(&*actual.members(), rows);
    }

    #[test]
    fn indexed_and_exhaustive_record_fitting_keep_the_same_field_origins() {
        // A dropped row can fit several wider rows. Rotate both those
        // holders and the exact duplicates through every position.
        let mut rows: Vec<_> = (0..32)
            .map(|n| {
                let mut fields = vec![("kind", int(n % 4)), ("id", int((n / 4) % 4))];
                if n >= 16 {
                    fields.reverse();
                }
                object(&fields)
            })
            .collect();
        rows.extend([
            object(&[("kind", int(1)), ("id", Ty::Int)]),
            object(&[("kind", Ty::Int), ("id", int(2))]),
            object(&[("kind", Ty::None), ("id", Ty::None)]),
            object(&[("kind", int(2))]),
            object(&[("id", int(2)), ("kind", int(1))]),
        ]);
        rows.push(Ty::String);
        check_record_index(rows);
    }

    #[test]
    fn names_mixed_with_records_retain_order_and_can_fit_a_spread() {
        let rows: Vec<_> = (0..32)
            .flat_map(|i| {
                let name = string(&format!("pkg-{i}"));
                [name.clone(), object(&[("name", name)]), int(i)]
            })
            .collect();
        assert_eq!(Ty::union(rows.clone()).members().as_ref(), rows);
        let spread = Ty::Object(Arc::new(ObjectTy::spreading(vec![Ty::String], vec![])));
        let actual = Ty::union(rows.iter().cloned().chain([spread.clone(), Ty::Int]));
        let expected: Vec<_> = rows
            .into_iter()
            .filter(|ty| matches!(ty, Ty::Object(_)))
            .chain([spread, Ty::Int])
            .collect();
        assert_eq!(actual.members().as_ref(), expected);
    }

    #[test]
    fn entry_pairs_keep_distinct_keys_and_check_repeated_and_wider_keys() {
        let pair = |key, value| Ty::Tuple(Arc::from([key, object(&[("version", value)])]));
        let mut rows: Vec<_> = (0..32).map(|i| pair(int(i), string("1"))).collect();
        rows.push(pair(Ty::None, Ty::String));
        assert_eq!(Ty::union(rows.clone()).members().as_ref(), rows);

        rows.push(pair(int(3), Ty::String));
        let kept = Ty::union(rows.clone());
        assert_eq!(kept.members().len(), 33);
        assert_eq!(kept.members().last(), rows.last());
        rows.push(pair(Ty::Int, Ty::String));
        assert_eq!(
            Ty::union(rows).members().as_ref(),
            &[pair(Ty::None, Ty::String), pair(Ty::Int, Ty::String)]
        );
    }

    #[test]
    fn short_literal_tuples_keep_order_and_check_wider_holders() {
        let mut rows = Vec::new();
        for i in 0..8 {
            rows.push(Ty::Tuple(vec![int(i), Ty::None].into()));
            rows.push(Ty::Tuple(vec![Ty::None, int(i)].into()));
        }
        rows.extend_from_within(0..4);
        assert_eq!(Ty::union(rows.clone()).members().as_ref(), &rows[..16]);
        rows.extend([
            Ty::Tuple(vec![Ty::Int, Ty::None].into()),
            Ty::Tuple(vec![int(1); 33].into()),
            Ty::List(Arc::new(Ty::Int)),
            Ty::Tuple(vec![Ty::None, Ty::Int].into()),
        ]);
        check_record_index(rows);
    }

    #[test]
    fn nested_record_and_tuple_discriminants_follow_strict_fitting() {
        let mut rows = vec![Ty::None];
        for n in 0..4 {
            let tag = int(n);
            for key in [
                object(&[("id", tag.clone()), ("note", Ty::None)]),
                object(&[("note", Ty::None), ("id", tag.clone())]),
                Ty::Tuple(vec![tag.clone(), Ty::None].into()),
                Ty::Tuple(vec![Ty::None, tag].into()),
            ] {
                for metadata in [Ty::Int, int(1)] {
                    rows.push(object(&[("kind", key.clone()), ("metadata", metadata)]));
                }
            }
        }
        let members: Vec<_> = rows.iter().cloned().enumerate().collect();
        assert_eq!(RecordIndex::new(&members).groups.len(), 13);
        check_record_index(rows.clone());
        // A wider key can absorb several records or tuples. Large or
        // deeper keys need the same conservative search.
        for key in [
            object(&[("id", Ty::Int), ("note", Ty::None)]),
            Ty::List(Arc::new(Ty::Any)),
            Ty::Tuple(vec![int(0); 33].into()),
            Ty::Tuple(vec![object(&[("x", int(1))])].into()),
            object(&[("id", int(1)), ("id", int(1))]),
        ] {
            let mut mixed = rows.clone();
            mixed.push(object(&[("kind", key), ("metadata", Ty::Int)]));
            let members: Vec<_> = mixed.iter().cloned().enumerate().collect();
            assert_eq!(RecordIndex::new(&members).groups.len(), 2);
            check_record_index(mixed);
        }
    }

    #[test]
    fn wider_records_partition_only_by_always_literal_fields() {
        let mut rows = Vec::new();
        for kind in [int(1), int(2), Ty::None] {
            for (left, right) in [
                (int(1), int(2)),
                (Ty::Int, int(2)),
                (int(1), Ty::Int),
                (Ty::None, Ty::Any),
                (Ty::Never, Ty::Int),
                (Ty::String, Ty::Error),
                (object(&[("nested", int(1))]), Ty::Int),
                (object(&[("nested", Ty::Int)]), Ty::Int),
            ] {
                let mut fields = [("kind", kind.clone()), ("left", left), ("right", right)];
                rows.push(object(&fields));
                fields.reverse();
                rows.push(object(&fields));
            }
            rows.push(object(&[("kind", kind), ("left", Ty::Int)]));
        }
        let members: Vec<_> = rows.iter().cloned().enumerate().collect();
        assert_eq!(RecordIndex::new(&members).groups.len(), 6);
        check_record_index(rows.clone());

        // Spreads, repeated names and nonobjects use the full search.
        for extra in [
            Ty::Object(Arc::new(ObjectTy::spreading(vec![Ty::Error], vec![]))),
            object(&[("kind", int(1)), ("kind", int(1))]),
            Ty::Any,
        ] {
            let mut mixed = rows.clone();
            mixed.push(extra);
            let members: Vec<_> = mixed.iter().cloned().enumerate().collect();
            assert_eq!(RecordIndex::new(&members).groups.len(), 1);
            check_record_index(mixed);
        }
    }

    fn check_record_index(mut rows: Vec<Ty>) {
        use crate::facts::SymbolKey;

        for (i, ty) in rows.iter_mut().enumerate() {
            let Ty::Object(row) = ty else { continue };
            let key = SymbolKey::BuiltIn(format!("row-{i}").into());
            let origins: Origins = vec![("kind".into(), Arc::from([key]))].into();
            Arc::make_mut(row).set_origins(Some(origins));
        }
        for _ in 0..rows.len() {
            let mut actual: Vec<_> = rows.iter().cloned().enumerate().collect();
            let mut expected = actual.clone();
            RecordIndex::default().simplify(&mut expected);
            RecordIndex::new(&actual).simplify(&mut actual);
            assert_eq!(actual, expected);
            for ((_, a), (_, b)) in actual.iter().zip(&expected) {
                assert_eq!(a.field_origins("kind"), b.field_origins("kind"));
            }
            rows.rotate_left(1);
        }
    }
}
