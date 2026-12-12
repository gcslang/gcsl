//! Narrowing types in branches, match arms and equality tests.
//! Inferred results simplify as unions, preserving first appearances.
//! Written annotations and the order of runtime tests remain separate.

use std::borrow::Cow;
use std::sync::Arc;

use super::{Literal, ObjectTy, Ty};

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
            // A scalar intersection ends in a simplified union. Repeating
            // the same scalar pairs cannot affect it. Keep every path for
            // records and nominal types, whose origins and marks matter.
            let members = self.test_members();
            let parts = pattern.test_members();
            let (members, parts) = if (matches!(members, Cow::Owned(_))
                || matches!(parts, Cow::Owned(_)))
                && !members.iter().chain(parts.iter()).all(narrowing_scalar)
            {
                (self.members(), pattern.members())
            } else {
                (members, parts)
            };
            let mut kept = Vec::new();
            for member in members.iter() {
                for part in parts.iter() {
                    kept.push(intersect_member(member, part, walk));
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
            for member in self.narrowing_members().iter() {
                let expanded = match member {
                    Ty::Bool => &[
                        Ty::Literal(Literal::Bool(true)),
                        Ty::Literal(Literal::Bool(false)),
                    ][..],
                    other => std::slice::from_ref(other),
                };
                for part in expanded {
                    if part.fits(pattern) {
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

    /// Only collapse repeated paths when the result is a simplified
    /// union of scalars, as for scalar subtraction or literal equality.
    fn narrowing_members(&self) -> Cow<'_, [Ty]> {
        let members = self.test_members();
        if matches!(members, Cow::Owned(_)) && !members.iter().all(narrowing_scalar) {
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
        Ty::union(kept.collect::<Vec<_>>())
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
