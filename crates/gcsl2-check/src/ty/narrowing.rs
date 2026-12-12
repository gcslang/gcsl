//! Narrowing types in branches, match arms and equality tests.
//! Inferred results simplify as unions, preserving first appearances.
//! Written annotations and the order of runtime tests remain separate.

use std::borrow::Cow;
use std::collections::HashSet;
use std::sync::Arc;

use super::{Literal, ObjectTy, Scalar, Ty};

impl Ty {
    /// The values of this type that are also values of `pattern`.
    pub fn intersect(&self, pattern: &Ty) -> Ty {
        self.intersect_in(pattern, &mut Narrowing::default())
    }

    fn intersect_in(&self, pattern: &Ty, walk: &mut Narrowing) -> Ty {
        if matches!(self, Ty::Error) || matches!(pattern, Ty::Error) {
            return Ty::Error;
        }
        // Any value's that are also `pattern`'s are `pattern`'s, kept as
        // written: simplified, a distinct type in it would be dropped inside
        // its payload's type, and a method called on a value of it chosen
        // for the payload rather than by its mark.
        match self {
            Ty::Any => return pattern.clone(),
            Ty::Var(var) if matches!(var.bound(), Ty::Any) => return pattern.clone(),
            _ => {}
        }
        walk.narrow(self, pattern, |walk| {
            // Each pair is intersected independently. Repeating the same
            // alias cannot change the simplified union of simple results.
            let members = self.test_members();
            let parts = pattern.test_members();
            let (members, parts) = if (matches!(members, Cow::Owned(_))
                || matches!(parts, Cow::Owned(_)))
                && !members.iter().chain(parts.iter()).all(simple_alternative)
            {
                (self.members(), pattern.members())
            } else {
                (members, parts)
            };
            let index = LiteralPattern::new(&members, &parts);
            let mut kept = Vec::new();
            for member in members.iter() {
                if let Some(found) = index.as_ref().and_then(|index| index.accepts(member)) {
                    if found {
                        kept.push(member.clone());
                    }
                    continue;
                }
                for part in parts.iter() {
                    let common = intersect_member(member, part, walk);
                    if !matches!(common, Ty::Never) {
                        kept.push(common);
                    }
                }
            }
            Ty::union(kept)
        })
    }

    /// The values of this type that are not values of `pattern`, as nearly
    /// as a type can say: `Int` without `1` is still `Int`, but `Bool`
    /// without `true` is `false`, and `{ kind: "git" | "tar" }` without `{
    /// kind: "git" }` is `{ kind: "tar" }`.
    pub fn subtract(&self, pattern: &Ty) -> Ty {
        self.subtract_in(pattern, &mut Narrowing::default())
    }

    fn subtract_in(&self, pattern: &Ty, walk: &mut Narrowing) -> Ty {
        if matches!(self, Ty::Error) || matches!(pattern, Ty::Error) {
            return Ty::Error;
        }
        walk.narrow(self, pattern, |walk| {
            let mut objects = None;
            let mut kept = Vec::new();
            let members = self.narrowing_members();
            let index = match pattern.unfold() {
                Ty::Union(parts) => LiteralPattern::new(&members, parts),
                _ => None,
            };
            for member in members.iter() {
                let expanded = match member {
                    Ty::Bool => &[
                        Ty::Literal(Literal::Bool(true)),
                        Ty::Literal(Literal::Bool(false)),
                    ][..],
                    other => std::slice::from_ref(other),
                };
                for part in expanded {
                    if index
                        .as_ref()
                        .and_then(|index| index.accepts(part))
                        .unwrap_or_else(|| part.fits(pattern))
                    {
                        continue;
                    }
                    // Only a record can lose part of itself when it
                    // does not fit the pattern as a whole.
                    let mut narrowed = part.clone();
                    if matches!(part, Ty::Object(_)) {
                        for pattern in objects.get_or_insert_with(|| pattern.members()).iter() {
                            narrowed = subtract_object(&narrowed, pattern, walk);
                        }
                    }
                    kept.push(narrowed);
                }
            }
            Ty::union(kept)
        })
    }

    /// For independent alternatives narrowed into a simplified union.
    /// Do not use this for a sequence of object patterns to subtract:
    /// each subtraction acts on the result of the preceding one.
    pub(crate) fn narrowing_members(&self) -> Cow<'_, [Ty]> {
        let members = self.test_members();
        if matches!(members, Cow::Owned(_)) && !members.iter().all(simple_alternative) {
            return self.members();
        }
        members
    }

    /// The values of this type that can equal `literal`, a literal type or
    /// `None`: an `Int` that equals `1` is `1`, but a `Float` that equals
    /// `1` is still a `Float`.
    pub fn narrow_equal(&self, literal: &Ty) -> Ty {
        let members = self.narrowing_members();
        let kept = members.iter().filter_map(|member| {
            if member.fits(literal) {
                Some(member.clone())
            } else if literal.fits(member) {
                Some(literal.clone())
            } else if *member == Ty::Float && literal.num_kind().is_some() {
                Some(Ty::Float)
            } else if *member == Ty::Any {
                Some(literal.clone())
            } else {
                None
            }
        });
        Ty::union(kept)
    }
}

/// At a recursive edge, keep the input type at that edge. The fields
/// around it can still narrow the result or rule out a match entirely.
/// Track only pairs on this path: the same pair reached in a sibling
/// field must be narrowed independently.
#[derive(Default)]
struct Narrowing {
    path: Vec<(Ty, Ty)>,
}

impl Narrowing {
    fn narrow(&mut self, ty: &Ty, pattern: &Ty, step: impl FnOnce(&mut Self) -> Ty) -> Ty {
        let unfolds = |ty: &Ty| matches!(ty, Ty::Named(_) | Ty::Var(_) | Ty::Union(_));
        if !unfolds(ty) && !unfolds(pattern) {
            return step(self);
        }
        let pair = (ty.clone(), pattern.clone());
        if self.path.contains(&pair) {
            return ty.clone();
        }
        self.path.push(pair);
        let narrowed = step(self);
        self.path.pop();
        narrowed
    }
}

/// Large lists of literal choices can occur on both sides of a pattern.
/// A literal intersects a scalar pattern in exactly itself or nothing.
/// Index only the pattern, so results still follow the input's order.
/// Broader inputs such as `String` still visit each matching alternative.
#[derive(Default)]
struct LiteralPattern<'a> {
    exact: HashSet<Scalar<'a>>,
    ints: bool,
    strings: bool,
    bools: bool,
}

impl<'a> LiteralPattern<'a> {
    fn new(members: &[Ty], parts: &'a [Ty]) -> Option<Self> {
        if members.len() < 16
            || parts.len() < 16
            || !members.iter().any(|ty| Scalar::of(ty).is_some())
        {
            return None;
        }
        let mut index = Self::default();
        for part in parts {
            match part {
                Ty::Int => index.ints = true,
                Ty::String => index.strings = true,
                Ty::Bool => index.bools = true,
                Ty::Float | Ty::Range | Ty::Bytes | Ty::Never => {}
                _ => {
                    index.exact.insert(Scalar::of(part)?);
                }
            }
        }
        Some(index)
    }

    fn accepts(&self, ty: &Ty) -> Option<bool> {
        let key = Scalar::of(ty)?;
        let open = match key {
            Scalar::Literal(Literal::Int(_)) => self.ints,
            Scalar::Literal(Literal::String(_)) => self.strings,
            Scalar::Literal(Literal::Bool(_)) => self.bools,
            Scalar::None => false,
        };
        Some(open || self.exact.contains(&key))
    }
}

/// A repeated application of the same alias to a plain row of scalars
/// has the same field origins and gives the same narrowed fields. Keep
/// different declarations, arguments and their first appearances in
/// order. Open rows and nominal values still use every path.
fn simple_alternative(ty: &Ty) -> bool {
    narrowing_scalar(ty)
        || matches!(ty, Ty::Object(row)
            if row.is_plain() && row.definitions().is_empty()
                && row.fields().iter().all(|(_, ty)| narrowing_scalar(ty)))
}

fn narrowing_scalar(ty: &Ty) -> bool {
    matches!(
        ty,
        Ty::Int
            | Ty::Float
            | Ty::Bool
            | Ty::String
            | Ty::Bytes
            | Ty::Range
            | Ty::None
            | Ty::Literal(_)
    )
}

/// The values of `member` that are also values of `part`, neither of
/// which is a union.
fn intersect_member(member: &Ty, part: &Ty, walk: &mut Narrowing) -> Ty {
    if member.fits(part) {
        return member.clone();
    }
    if part.fits(member) {
        return part.clone();
    }
    let nominal = |ty: &Ty| matches!(ty, Ty::Named(named) if !named.def.is_alias());
    match (member, part) {
        // A type parameter's values that are also `part`'s are among its
        // bound's.
        (Ty::Var(var), _) => return var.bound().intersect_in(part, walk),
        (_, Ty::Var(var)) => return member.intersect_in(&var.bound(), walk),
        // A named type's values are told apart by their mark, so the
        // values of one that are also `part`'s are taken to be all of it,
        // if its payload has any in common.
        (Ty::Named(named), _) if nominal(member) => {
            return if named.payload().intersect_in(part, walk) == Ty::Never {
                Ty::Never
            } else if nominal(part) {
                // Overlapping payloads alone do not prove that a value
                // has the pattern's mark. The successful test does. If
                // neither nominal type fits the other, retain the tested
                // type so its fields and methods are available in the arm.
                part.clone()
            } else {
                member.clone()
            };
        }
        (_, Ty::Named(named)) if nominal(part) => {
            return if member.intersect_in(named.payload(), walk) == Ty::Never {
                Ty::Never
            } else {
                part.clone()
            };
        }
        _ => {}
    }
    match (member, part) {
        (Ty::Bool, Ty::Bool) => Ty::Bool,
        // An object with the fields the pattern names, narrowed to it.
        (Ty::Object(object), Ty::Object(pattern)) => {
            let mut fields = object.fields.clone();
            for (name, pattern_ty) in &pattern.fields {
                let Some(field) = fields.iter_mut().find(|(field, _)| field == name) else {
                    // A field of a type parameter's value, or one a type for
                    // other fields takes, may be there.
                    if !object.spreads.is_empty() || !object.rests.is_empty() {
                        return member.clone();
                    }
                    return Ty::Never;
                };
                let narrowed = field.1.intersect_in(pattern_ty, walk);
                if narrowed == Ty::Never {
                    return Ty::Never;
                }
                field.1 = narrowed;
            }
            let mut keyed = object.keyed.clone();
            for (key, pattern_ty) in &pattern.keyed {
                let Some(field) = keyed.iter_mut().find(|(field, _)| field == key) else {
                    if !object.rests.is_empty() {
                        return member.clone();
                    }
                    return Ty::Never;
                };
                let narrowed = field.1.intersect_in(pattern_ty, walk);
                if narrowed == Ty::Never {
                    return Ty::Never;
                }
                field.1 = narrowed;
            }
            Ty::Object(Arc::new(
                ObjectTy::keyed(object.spreads.clone(), fields, keyed, object.rests.clone())
                    .carrying(object),
            ))
        }
        (Ty::Tuple(items), Ty::Tuple(pattern)) if items.len() == pattern.len() => {
            let items: Vec<Ty> = items
                .iter()
                .zip(pattern.iter())
                .map(|(item, pattern)| item.intersect_in(pattern, walk))
                .collect();
            if items.contains(&Ty::Never) {
                Ty::Never
            } else {
                Ty::Tuple(items.into())
            }
        }
        (Ty::List(element), Ty::Tuple(pattern)) => {
            let items: Vec<Ty> = pattern
                .iter()
                .map(|pattern| element.intersect_in(pattern, walk))
                .collect();
            if items.contains(&Ty::Never) {
                Ty::Never
            } else {
                Ty::Tuple(items.into())
            }
        }
        (Ty::Tuple(items), Ty::List(element)) => {
            let items: Vec<Ty> = items
                .iter()
                .map(|item| item.intersect_in(element, walk))
                .collect();
            if items.contains(&Ty::Never) {
                Ty::Never
            } else {
                Ty::Tuple(items.into())
            }
        }
        (Ty::List(a), Ty::List(b)) => Ty::List(Arc::new(a.intersect_in(b, walk))),
        _ => Ty::Never,
    }
}

/// `member` without the values of `pattern`, an object type, as nearly as
/// a type can say: when the pattern differs from the member in one field,
/// that field loses the pattern's values. Otherwise `member`, unchanged.
fn subtract_object(member: &Ty, pattern: &Ty, walk: &mut Narrowing) -> Ty {
    let (Ty::Object(object), Ty::Object(pattern)) = (member, pattern) else {
        return member.clone();
    };
    enum Field {
        Named(usize),
        Keyed(usize),
    }
    let mut differing = None;
    for (name, pattern_ty) in &pattern.fields {
        let Some((index, field_ty)) = object.field(name) else {
            // The member lacks a field the pattern needs: none of its
            // values match.
            return member.clone();
        };
        if !field_ty.fits(pattern_ty) {
            if differing.is_some() {
                return member.clone();
            }
            differing = Some((Field::Named(index), field_ty, pattern_ty));
        }
    }
    // A listed literal key is a required field too. Ignoring it can
    // make a single arm such as `{ [1]: String }` appear exhaustive.
    for (key, pattern_ty) in &pattern.keyed {
        let Some(index) = object.keyed.iter().position(|(listed, _)| listed == key) else {
            return member.clone();
        };
        let field_ty = &object.keyed[index].1;
        if !field_ty.fits(pattern_ty) {
            if differing.is_some() {
                return member.clone();
            }
            differing = Some((Field::Keyed(index), field_ty, pattern_ty));
        }
    }
    let Some((index, field, pattern)) = differing else {
        return Ty::Never;
    };
    let narrowed = field.subtract_in(pattern, walk);
    if narrowed == Ty::Never {
        return Ty::Never;
    }
    let mut result = object.with_fields(object.fields.clone());
    match index {
        Field::Named(index) => result.fields[index].1 = narrowed,
        Field::Keyed(index) => result.keyed[index].1 = narrowed,
    }
    Ty::Object(Arc::new(result))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ty::tests::{int, string};

    #[test]
    fn indexed_patterns_agree_with_pairwise_narrowing_in_source_order() {
        let mut values: Vec<Ty> = (0..48).rev().map(int).collect();
        values.extend([
            string("lib"),
            Ty::None,
            Ty::Literal(Literal::Bool(true)),
            int(2),
        ]);
        let mut parts: Vec<Ty> = (0..32).map(int).collect();
        parts.extend([
            Ty::None,
            int(1),
            string("pkg"),
            Ty::Literal(Literal::Bool(false)),
        ]);
        for extra in [
            Ty::Float,
            Ty::String,
            Ty::Int,
            Ty::Bool,
            Ty::Bytes,
            Ty::Range,
            string("lib"),
        ] {
            let mut patterns = parts.clone();
            patterns.push(extra);
            let pattern = Ty::written_union(patterns.iter().cloned());
            assert!(LiteralPattern::new(&values, &patterns).is_some());
            for tail in [Ty::None, Ty::Bool, Ty::Int, Ty::String] {
                let members = values.iter().cloned().chain([tail]).collect::<Vec<_>>();
                let ty = Ty::written_union(members.iter().cloned());
                let common = Ty::union(members.iter().flat_map(|member| {
                    patterns
                        .iter()
                        .map(move |part| intersect_member(member, part, &mut Narrowing::default()))
                }));
                let left = Ty::union(members.iter().map(|member| member.subtract(&pattern)));
                assert_eq!(ty.intersect(&pattern), common);
                assert_eq!(ty.subtract(&pattern), left);
            }
        }
        parts.push(Ty::Any);
        assert!(LiteralPattern::new(&values, &parts).is_none());
    }
}
