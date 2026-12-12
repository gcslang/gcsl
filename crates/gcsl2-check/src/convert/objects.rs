//! An object's keys select a projection without forcing any fields. If
//! several alternatives have exactly those keys, the choice between their
//! fields must stay lazy too.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Arc;

use crate::{Literal, ObjectTy, Ty};

#[derive(PartialEq, Eq, Hash, PartialOrd, Ord)]
enum Key<'a> {
    Name(&'a str),
    String(&'a str),
    Int(&'a gcsl2_runtime::Int),
    Bool(bool),
    None,
}

fn closed(ty: &Ty) -> Option<&ObjectTy> {
    if matches!(ty, Ty::Named(named) if named.def.is_recursive()) {
        return None;
    }
    let Ty::Object(row) = ty.unfold() else {
        return None;
    };
    (row.spreads().is_empty() && row.rests().is_empty() && row.definitions().is_empty())
        .then_some(row)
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
    'member: for (i, member) in members.iter().enumerate() {
        let Some(row) = closed(member) else { continue };
        if inputs.is_some_and(|inputs| !inputs.iter().any(|ty| ty.fits_converting(member))) {
            continue;
        }
        let mut keys: Vec<_> = row
            .fields()
            .iter()
            .map(|(name, _)| Key::Name(name))
            .collect();
        for (key, _) in row.keyed_fields() {
            keys.push(match key {
                Ty::Literal(Literal::Int(value)) => Key::Int(value),
                Ty::Literal(Literal::Bool(value)) => Key::Bool(*value),
                Ty::Literal(Literal::String(value)) => Key::String(value),
                Ty::None => Key::None,
                _ => continue 'member,
            });
        }
        keys.sort_unstable();
        if !keys.windows(2).any(|pair| pair[0] == pair[1]) {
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
