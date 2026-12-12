//! An object's keys select a projection without forcing any fields. If
//! several alternatives have exactly those keys, the choice between their
//! fields must stay lazy too.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::{Literal, ObjectTy, Ty};

#[derive(PartialEq, Eq, Hash, PartialOrd, Ord)]
enum Key<'a> {
    Name(&'a str),
    Int(&'a gcsl2_runtime::Int),
    Bool(bool),
    None,
}

fn target_row(ty: &Ty) -> Option<&ObjectTy> {
    if matches!(ty, Ty::Named(named) if named.def.is_recursive()) {
        return None;
    }
    let Ty::Object(row) = ty.unfold() else {
        return None;
    };
    (row.spreads().is_empty() && row.definitions().is_empty()).then_some(row)
}

fn closed(ty: &Ty) -> Option<&ObjectTy> {
    target_row(ty).filter(|row| row.rests().is_empty())
}

/// Closed alternatives are already grouped by their keys. Optional
/// fields and typed rests require preserving the original choice.
pub(super) fn has_open_alternatives(members: &[Ty]) -> bool {
    let mut open = false;
    let mut rows = 0;
    for member in members {
        if let Some(row) = target_row(member) {
            rows += 1;
            open |= !row.rests().is_empty();
            if open && rows >= 2 {
                return true;
            }
        }
    }
    false
}

fn keys(row: &ObjectTy) -> Option<Vec<Key<'_>>> {
    let mut keys: Vec<_> = row
        .fields()
        .iter()
        .map(|(name, _)| Key::Name(name))
        .collect();
    for (key, _) in row.keyed_fields() {
        keys.push(match key {
            Ty::Literal(Literal::Int(value)) => Key::Int(value),
            Ty::Literal(Literal::Bool(value)) => Key::Bool(*value),
            Ty::None => Key::None,
            _ => return None,
        });
    }
    keys.sort_unstable();
    (!keys.windows(2).any(|pair| pair[0] == pair[1])).then_some(keys)
}

fn plain_scalar(ty: &Ty) -> bool {
    matches!(
        ty,
        Ty::Int | Ty::Bool | Ty::String | Ty::Bytes | Ty::Range | Ty::None | Ty::Literal(_)
    )
}

fn plain_column(ty: &Ty) -> bool {
    match ty {
        Ty::List(item) => plain_scalar(item),
        Ty::Tuple(items) => items.iter().all(plain_scalar),
        _ => plain_scalar(ty),
    }
}

/// Grouping records can leave a separate tuple of dependency names for
/// every package in a column. None of those alternatives can convert if
/// both sides contain only unmarked, non-float scalars and sequences of
/// those scalars. Check both sides before joining the inputs per tuple.
pub(super) fn plain_sequences(source: &Ty, target: &Ty) -> bool {
    let Ty::Union(choices) = target else {
        return false;
    };
    choices.iter().all(plain_column)
        && match source {
            Ty::Union(inputs) => inputs.iter().all(plain_column),
            _ => plain_column(source),
        }
}

/// A generic call can give a type parameter the union of the records it
/// was passed. If those very records all have one shape and no field can
/// need conversion, grouping them by their keys and checking every pair
/// would produce no plan. In particular, keep floats, marks and callbacks
/// on the ordinary path, including inside lists.
pub(super) fn same_plain_rows(source: &Ty, target: &Ty) -> bool {
    // For a List<T> parameter the tuple supplies the alternatives
    // directly, before the item types have been joined. As in the
    // regular conversion, follow aliases but stop at distinct types.
    let (inputs, target) = match (source, target.unfold()) {
        (Ty::Union(inputs), _) => (inputs, target),
        (Ty::Tuple(items), Ty::List(element)) => (items, element.as_ref()),
        _ => return false,
    };
    let Ty::Union(rows) = target else {
        return false;
    };
    let Some(Ty::Object(first)) = rows.first() else {
        return false;
    };
    inputs.len() == rows.len()
        && inputs.iter().zip(rows.iter()).all(|(input, row)| {
            let (Ty::Object(input), Ty::Object(row)) = (input, row) else {
                return false;
            };
            Arc::ptr_eq(input, row)
                && row.is_plain()
                && row.definitions().is_empty()
                && row.fields().len() == first.fields().len()
                && row
                    .fields()
                    .iter()
                    .zip(first.fields())
                    .all(|((name, ty), (key, _))| name == key && plain_column(ty))
        })
        // The shared field names must also be unique.
        && first.is_data_record()
}

/// Flatten a union of simple rows for a full projection. Grouping keeps
/// each shape at its first occurrence, and these fields never convert.
/// Visiting the very same alias again would therefore add no information.
/// This does not hold for arbitrary rows: a repeated float field, for
/// example, can change the conversion plan embedded in a lazy identity.
pub(super) fn scalar_rows(members: &[Ty]) -> Option<Vec<Ty>> {
    use crate::ty::SharedType;

    fn add(ty: &Ty, rows: &mut Vec<Ty>, seen: &mut HashSet<SharedType>) -> bool {
        match ty {
            Ty::Named(named) if named.def.is_alias() && !named.def.is_recursive() => {
                if let Some(key) = SharedType::for_conversion(ty)
                    && !seen.insert(key)
                {
                    return true;
                }
                add(named.payload(), rows, seen)
            }
            Ty::Union(members) => members.iter().all(|member| add(member, rows, seen)),
            Ty::Object(row)
                if row.is_plain()
                    && row.definitions().is_empty()
                    && row.fields().iter().all(|(_, field)| plain_scalar(field))
                    && keys(row).is_some() =>
            {
                rows.push(ty.clone());
                true
            }
            _ => false,
        }
    }

    let mut rows = Vec::new();
    let mut seen = HashSet::new();
    members
        .iter()
        .all(|member| add(member, &mut rows, &mut seen))
        .then_some(rows)
}

/// Comparing target keys alone is ambiguous if two possible inputs have
/// those keys but only one fits the corresponding field types. An exact
/// test of the input's own keys can then recover the static choice without
/// looking at any of the values. A bound, spread or optional field cannot
/// promise that key set. Only the input must promise it: a target's
/// optional fields or other keys are handled by its ordinary plan.
pub(super) fn distinguish_inputs(inputs: &[Ty], members: &[Ty]) -> bool {
    if inputs.len() < 2 || members.len() < 2 || !members.iter().all(|ty| target_row(ty).is_some()) {
        return false;
    }
    let mut shapes = HashSet::new();
    for input in inputs {
        let Some(keys) = closed(input).and_then(keys) else {
            return false;
        };
        if !shapes.insert(keys) {
            return false;
        }
    }
    members.iter().any(|member| {
        let target = target_row(member).expect("only record targets");
        let mut fits = false;
        let mut misses = false;
        for input in inputs {
            let row = closed(input).expect("only closed inputs");
            if target
                .fields()
                .iter()
                .all(|(key, _)| row.field(key).is_some())
                && target
                    .keyed_fields()
                    .iter()
                    .all(|(key, _)| row.keyed_field(key).is_some())
            {
                if input.fits_converting(member) {
                    fits = true;
                } else {
                    misses = true;
                }
                if fits && misses {
                    return true;
                }
            }
        }
        false
    })
}

/// Group only the conversion plans. Fitting, narrowing and result types
/// still use the original union, including correlations between fields.
/// Keep the first row's position and field order for runtime tie breaking.
pub(super) fn group<'a>(members: &'a [Ty], inputs: Option<&[Ty]>) -> Cow<'a, [Ty]> {
    // Where the checker knows a single source object it can choose by
    // all its fields at once, including a literal discriminant.
    if inputs.is_some_and(|inputs| {
        inputs
            .iter()
            .filter(|ty| matches!(ty, Ty::Object(_)))
            .nth(1)
            .is_none()
    }) || members.iter().filter_map(closed).nth(1).is_none()
    {
        return Cow::Borrowed(members);
    }
    let mut groups: HashMap<Vec<Key<'_>>, Vec<(usize, &ObjectTy)>> = HashMap::new();
    for (i, member) in members.iter().enumerate() {
        let Some(row) = closed(member) else { continue };
        // A generic argument often keeps the original alternatives in
        // order, even if their fields need conversion. The same record
        // always fits itself. Otherwise try every input as usual.
        if let Some(inputs) = inputs
            && !matches!((inputs.get(i), member),
                (Some(Ty::Object(given)), Ty::Object(target)) if Arc::ptr_eq(given, target))
            && !inputs.iter().any(|ty| ty.fits_converting(member))
        {
            continue;
        }
        if let Some(keys) = keys(row) {
            groups.entry(keys).or_default().push((i, row));
        }
    }
    let mut result = Cow::Borrowed(members);
    for rows in groups.into_values().filter(|rows| rows.len() > 1) {
        let (index, first) = rows[0];
        let fields = first
            .fields()
            .iter()
            .map(|(name, _)| {
                let types = rows
                    .iter()
                    .map(|(_, row)| row.field(name).expect("same names").1.clone());
                (name.clone(), Ty::written_union(types))
            })
            .collect();
        let keyed = first
            .keyed_fields()
            .iter()
            .map(|(key, _)| {
                let types = rows
                    .iter()
                    .map(|(_, row)| row.keyed_field(key).expect("same keys").clone());
                (key.clone(), Ty::written_union(types))
            })
            .collect();
        let output = result.to_mut();
        output[index] = Ty::Object(Arc::new(ObjectTy::keyed(
            Vec::new(),
            fields,
            keyed,
            Vec::new(),
        )));
        for &(i, _) in &rows[1..] {
            output[i] = Ty::Never;
        }
    }
    if let Cow::Owned(output) = &mut result {
        output.retain(|member| !matches!(member, Ty::Never));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grouping_checks_late_inputs_and_excludes_non_matching_records() {
        let row = |ty| Ty::Object(Arc::new(ObjectTy::new(vec![("n".into(), ty)])));
        let members = [row(Ty::String), row(Ty::Float), row(Ty::Bool)];
        // First input shared, second out of position and needs
        // conversion, third target absent despite the matching key.
        let inputs = [members[0].clone(), Ty::None, row(Ty::Int)];
        let result = group(&members, Some(&inputs));
        let combined = row(Ty::written_union([Ty::String, Ty::Float]));
        assert_eq!(result.as_ref(), [combined, members[2].clone()]);
    }

    #[test]
    fn grouped_sequences_skip_only_plain_scalar_items_on_both_sides() {
        let choices = |ty| {
            Ty::written_union([
                Ty::None,
                Ty::List(Arc::new(Ty::String)),
                Ty::Tuple(vec![Ty::Bool, ty].into()),
            ])
        };
        let plain = choices(Ty::Int);
        assert!(plain_sequences(&plain, &plain));
        assert!(plain_sequences(&Ty::List(Arc::new(Ty::String)), &plain));
        for item in [
            Ty::Any,
            Ty::Float,
            Ty::Callable,
            Ty::empty_object(),
            Ty::List(Arc::new(Ty::Int)),
        ] {
            let other = choices(item);
            assert!(!plain_sequences(&plain, &other));
            assert!(!plain_sequences(&other, &plain));
        }
    }
}
