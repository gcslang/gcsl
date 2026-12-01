//! Types.
//!
//! A type is a set of values. A union, `A | B`, holds the values of both;
//! a literal type, such as `1` or `"debug"`, holds one value. The checker
//! keeps unions simplified: flattened, without repeats, and without a
//! member that fits inside another, so `1 | Int` is `Int` and `true |
//! false` is `Bool`.
//!
//! One object type fits another when they have the same fields, in the
//! same order, and each field's type fits the other's: `{ kind: "git" }`
//! fits `{ kind: String }`. An object with more fields does not yet fit a
//! type with fewer, because stripping extra fields is not built.

use std::fmt;
use std::sync::Arc;

use gcsl2_runtime::ir::{NumKind, TypeTest};
use gcsl2_runtime::{FieldName, Int, Shape, Value};
use gcsl2_syntax::name;

/// A type.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Ty {
    /// Integers.
    Int,
    /// Floats.
    Float,
    /// `true` and `false`.
    Bool,
    /// Text.
    String,
    /// `none`, alone.
    None,
    /// One value: an integer, a string or a boolean.
    Literal(Literal),
    /// Lists of the element type.
    List(Arc<Ty>),
    /// Ranges of integers, as in `0..10`.
    Range,
    /// Objects with these fields.
    Object(Arc<ObjectTy>),
    /// The values of each member. Always simplified, with at least two
    /// members; see [`Ty::union`].
    Union(Arc<[Ty]>),
    /// No values: the type of an expression that never gives one, such as
    /// `break`, and of the elements of an empty list.
    Never,
    /// The type of an expression that is already wrong.
    Error,
}

/// The value of a literal type.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Literal {
    /// An integer.
    Int(Int),
    /// A string.
    String(Arc<str>),
    /// `true` or `false`.
    Bool(bool),
}

impl Literal {
    /// The type of every value like this one.
    pub fn base(&self) -> Ty {
        match self {
            Literal::Int(_) => Ty::Int,
            Literal::String(_) => Ty::String,
            Literal::Bool(_) => Ty::Bool,
        }
    }

    /// The literal as a value.
    pub fn value(&self) -> Value {
        match self {
            Literal::Int(value) => Value::Int(value.clone()),
            Literal::String(text) => Value::String(text.clone()),
            Literal::Bool(value) => Value::Bool(*value),
        }
    }
}

/// The type of an object: its fields' names and types, in order.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ObjectTy {
    fields: Vec<(Arc<str>, Ty)>,
}

impl ObjectTy {
    /// The type of objects with `fields`, in order.
    pub fn new(fields: Vec<(Arc<str>, Ty)>) -> Self {
        Self { fields }
    }

    /// The fields' names and types, in order.
    pub fn fields(&self) -> &[(Arc<str>, Ty)] {
        &self.fields
    }

    /// The index and type of the field named `name`.
    pub fn field(&self, name: &str) -> Option<(usize, &Ty)> {
        self.fields
            .iter()
            .enumerate()
            .find_map(|(index, (field, ty))| (&**field == name).then_some((index, ty)))
    }

    /// The runtime shape of objects of this type.
    pub fn shape(&self) -> Shape {
        Shape::new(
            self.fields
                .iter()
                .map(|(field, _)| FieldName {
                    name: field.clone(),
                    written: name::display(field).into(),
                })
                .collect::<Vec<_>>(),
        )
    }
}

impl Ty {
    /// The empty object's type, `{}`.
    pub fn empty_object() -> Self {
        Ty::Object(Arc::new(ObjectTy::new(Vec::new())))
    }

    /// The union of `members`, simplified: nested unions are flattened,
    /// `Never` and repeats are dropped, and so is any member that fits
    /// inside another. A union with an error in it is an error.
    pub fn union(members: impl IntoIterator<Item = Ty>) -> Ty {
        let mut flat: Vec<Ty> = Vec::new();
        for member in members {
            match member {
                Ty::Union(inner) => flat.extend(inner.iter().cloned()),
                Ty::Error => return Ty::Error,
                Ty::Never => {}
                other => flat.push(other),
            }
        }
        // `true | false` is `Bool`.
        let has = |flat: &[Ty], value: bool| flat.contains(&Ty::Literal(Literal::Bool(value)));
        if has(&flat, true) && has(&flat, false) {
            flat.push(Ty::Bool);
        }
        let mut kept: Vec<Ty> = Vec::with_capacity(flat.len());
        for (index, member) in flat.iter().enumerate() {
            // Drop a member that fits inside another, keeping the first of
            // two equal ones.
            let absorbed = flat.iter().enumerate().any(|(other_index, other)| {
                other_index != index
                    && member.fits(other)
                    && (!other.fits(member) || other_index < index)
            });
            if !absorbed {
                kept.push(member.clone());
            }
        }
        match kept.len() {
            0 => Ty::Never,
            1 => kept.pop().expect("one member"),
            _ => Ty::Union(kept.into()),
        }
    }

    /// The type's members: those of a union, or the type itself. `Never`
    /// has none.
    pub fn members(&self) -> &[Ty] {
        match self {
            Ty::Union(members) => members,
            Ty::Never => &[],
            other => std::slice::from_ref(other),
        }
    }

    /// Whether every value of this type is a value of `other`. An error
    /// fits anything, and anything fits an error.
    pub fn fits(&self, other: &Ty) -> bool {
        match (self, other) {
            (Ty::Error, _) | (_, Ty::Error) | (Ty::Never, _) => true,
            (Ty::Union(members), _) => members.iter().all(|member| member.fits(other)),
            (_, Ty::Union(members)) => members.iter().any(|member| self.fits(member)),
            (Ty::Literal(literal), _) if literal.base() == *other => true,
            (Ty::List(a), Ty::List(b)) => a.fits(b),
            (Ty::Object(a), Ty::Object(b)) => {
                a.fields.len() == b.fields.len()
                    && a.fields
                        .iter()
                        .zip(&b.fields)
                        .all(|((a_name, a_ty), (b_name, b_ty))| a_name == b_name && a_ty.fits(b_ty))
            }
            _ => self == other,
        }
    }

    /// The type with its literal types widened to their bases, as a value
    /// that is meant to change has: `1` becomes `Int`, and `{ kind: "git" }`
    /// becomes `{ kind: String }`.
    pub fn widen(&self) -> Ty {
        match self {
            Ty::Literal(literal) => literal.base(),
            Ty::List(element) => Ty::List(Arc::new(element.widen())),
            Ty::Object(object) => Ty::Object(Arc::new(ObjectTy::new(
                object
                    .fields
                    .iter()
                    .map(|(name, ty)| (name.clone(), ty.widen()))
                    .collect(),
            ))),
            Ty::Union(members) => Ty::union(members.iter().map(Ty::widen)),
            other => other.clone(),
        }
    }

    /// The type as one object type, if every value of it is an object with
    /// the same fields in the same order: an object type, or a union of
    /// them, whose fields then have the union of the members' types. So
    /// the value of `if c { { kind = "git" } } else { { kind = "tar" } }`
    /// has a field `kind` of type `"git" | "tar"`, at the same place in
    /// either object.
    pub fn as_object(&self) -> Option<Arc<ObjectTy>> {
        match self {
            Ty::Object(object) => Some(object.clone()),
            Ty::Union(members) => {
                let objects: Vec<&ObjectTy> = members
                    .iter()
                    .map(|member| match member {
                        Ty::Object(object) => Some(&**object),
                        _ => None,
                    })
                    .collect::<Option<_>>()?;
                let first = objects.first()?;
                let same_names = objects.iter().all(|object| {
                    object.fields.len() == first.fields.len()
                        && object
                            .fields
                            .iter()
                            .zip(&first.fields)
                            .all(|((a, _), (b, _))| a == b)
                });
                if !same_names {
                    return None;
                }
                let fields = first
                    .fields
                    .iter()
                    .enumerate()
                    .map(|(index, (name, _))| {
                        let ty =
                            Ty::union(objects.iter().map(|object| object.fields[index].1.clone()));
                        (name.clone(), ty)
                    })
                    .collect();
                Some(Arc::new(ObjectTy::new(fields)))
            }
            _ => None,
        }
    }

    /// The values of this type that are also values of `pattern`.
    pub fn intersect(&self, pattern: &Ty) -> Ty {
        if matches!(self, Ty::Error) || matches!(pattern, Ty::Error) {
            return Ty::Error;
        }
        let mut kept = Vec::new();
        for member in self.members() {
            for part in pattern.members() {
                if member.fits(part) {
                    kept.push(member.clone());
                } else if part.fits(member) {
                    kept.push(part.clone());
                } else if let (Ty::Bool, Ty::Bool) = (member, part) {
                    kept.push(Ty::Bool);
                }
            }
        }
        Ty::union(kept)
    }

    /// The values of this type that are not values of `pattern`, as nearly
    /// as a type can say: `Int` without `1` is still `Int`, but `Bool`
    /// without `true` is `false`.
    pub fn subtract(&self, pattern: &Ty) -> Ty {
        if matches!(self, Ty::Error) || matches!(pattern, Ty::Error) {
            return Ty::Error;
        }
        let mut kept = Vec::new();
        for member in self.members() {
            let expanded: Vec<Ty> = match member {
                Ty::Bool => vec![
                    Ty::Literal(Literal::Bool(true)),
                    Ty::Literal(Literal::Bool(false)),
                ],
                other => vec![other.clone()],
            };
            kept.extend(expanded.into_iter().filter(|part| !part.fits(pattern)));
        }
        Ty::union(kept)
    }

    /// The values of this type that can equal `literal`, a literal type or
    /// `None`: an `Int` that equals `1` is `1`, but a `Float` that equals
    /// `1` is still a `Float`.
    pub fn narrow_equal(&self, literal: &Ty) -> Ty {
        let kept = self.members().iter().filter_map(|member| {
            if member.fits(literal) {
                Some(member.clone())
            } else if literal.fits(member) {
                Some(literal.clone())
            } else if *member == Ty::Float && literal.num_kind().is_some() {
                Some(Ty::Float)
            } else {
                None
            }
        });
        Ty::union(kept.collect::<Vec<_>>())
    }

    /// Whether some value is of both types, as far as `==` is concerned:
    /// literal types are widened, and an `Int` can equal a `Float`.
    pub fn may_equal(&self, other: &Ty) -> bool {
        let numeric = |ty: &Ty| ty.widen().num_kind().is_some();
        self.widen().members().iter().any(|a| {
            other.widen().members().iter().any(|b| {
                (numeric(a) && numeric(b)) || a.fits(b) || b.fits(a) || lists_may_equal(a, b)
            })
        })
    }

    /// The kind of number every value of this type is, if they are all
    /// numbers of one kind.
    pub(crate) fn num_kind(&self) -> Option<NumKind> {
        match self.widen() {
            Ty::Int => Some(NumKind::Int),
            Ty::Float => Some(NumKind::Float),
            _ => None,
        }
    }

    /// Whether every value of this type is a string.
    pub(crate) fn is_string(&self) -> bool {
        self.widen() == Ty::String
    }

    /// Whether every value of this type is a boolean.
    pub(crate) fn is_bool(&self) -> bool {
        self.widen() == Ty::Bool
    }

    /// The runtime tests that tell whether a value is of this type: it is
    /// if any test passes.
    pub(crate) fn tests(&self) -> Vec<TypeTest> {
        self.members()
            .iter()
            .map(|member| match member {
                Ty::Int => TypeTest::Int,
                Ty::Float => TypeTest::Float,
                Ty::Bool => TypeTest::Bool,
                Ty::String => TypeTest::String,
                Ty::None => TypeTest::None,
                Ty::Literal(literal) => TypeTest::Literal(literal.value()),
                Ty::List(_) => TypeTest::List,
                Ty::Range => TypeTest::Range,
                Ty::Object(_) => TypeTest::Object,
                Ty::Union(_) | Ty::Never | Ty::Error => {
                    unreachable!("a union's members are none of these")
                }
            })
            .collect()
    }

    /// The type with an article, as diagnostics mention it. A literal type
    /// is described by its base, which says more to a reader.
    pub(crate) fn with_article(&self) -> String {
        match self {
            Ty::Int => "an `Int`".to_owned(),
            Ty::Float => "a `Float`".to_owned(),
            Ty::Bool => "a `Bool`".to_owned(),
            Ty::String => "a `String`".to_owned(),
            Ty::None => "`none`".to_owned(),
            Ty::Literal(literal) => literal.base().with_article(),
            Ty::List(_) => format!("a list, `{self}`"),
            Ty::Range => "a range".to_owned(),
            Ty::Object(_) => format!("an object, `{self}`"),
            Ty::Union(_) => match self.widen() {
                widened @ Ty::Union(_) => format!("`{widened}`"),
                widened => widened.with_article(),
            },
            Ty::Never => "`Never`".to_owned(),
            Ty::Error => "an error".to_owned(),
        }
    }
}

/// Whether two list types share a value: any two do, since both hold the
/// empty list.
fn lists_may_equal(a: &Ty, b: &Ty) -> bool {
    matches!((a, b), (Ty::List(_), Ty::List(_)))
}

impl fmt::Display for Ty {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Ty::Int => f.write_str("Int"),
            Ty::Float => f.write_str("Float"),
            Ty::Bool => f.write_str("Bool"),
            Ty::String => f.write_str("String"),
            Ty::None => f.write_str("None"),
            Ty::Literal(literal) => write!(f, "{}", literal.value()),
            Ty::List(element) => write!(f, "List<{element}>"),
            Ty::Range => f.write_str("Range"),
            Ty::Never => f.write_str("Never"),
            Ty::Error => f.write_str("{error}"),
            Ty::Union(members) => {
                for (index, member) in members.iter().enumerate() {
                    if index > 0 {
                        f.write_str(" | ")?;
                    }
                    write!(f, "{member}")?;
                }
                Ok(())
            }
            Ty::Object(object) if object.fields.is_empty() => f.write_str("{}"),
            Ty::Object(object) => {
                f.write_str("{ ")?;
                for (index, (field, ty)) in object.fields.iter().enumerate() {
                    if index > 0 {
                        f.write_str("; ")?;
                    }
                    write!(f, "{}: {ty}", name::display(field))?;
                }
                f.write_str(" }")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn int(value: i64) -> Ty {
        Ty::Literal(Literal::Int(Int::from(value)))
    }

    fn string(text: &str) -> Ty {
        Ty::Literal(Literal::String(text.into()))
    }

    fn boolean(value: bool) -> Ty {
        Ty::Literal(Literal::Bool(value))
    }

    #[test]
    fn unions_are_simplified() {
        assert_eq!(Ty::union([int(1), Ty::Int]), Ty::Int);
        assert_eq!(Ty::union([Ty::Int, int(1), Ty::Int]), Ty::Int);
        assert_eq!(Ty::union([boolean(true), boolean(false)]), Ty::Bool);
        assert_eq!(Ty::union([Ty::Never, Ty::String]), Ty::String);
        assert_eq!(Ty::union([]), Ty::Never);
        assert_eq!(
            Ty::union([int(1), Ty::union([int(2), int(1)])]).to_string(),
            "1 | 2"
        );
        assert_eq!(
            Ty::union([Ty::List(Arc::new(int(1))), Ty::List(Arc::new(Ty::Int))]).to_string(),
            "List<Int>"
        );
    }

    #[test]
    fn narrowing() {
        let ty = Ty::union([Ty::Int, Ty::String, Ty::None]);
        assert_eq!(ty.intersect(&Ty::Int), Ty::Int);
        assert_eq!(ty.intersect(&int(1)), int(1));
        assert_eq!(ty.subtract(&Ty::None).to_string(), "Int | String");
        assert_eq!(ty.subtract(&int(1)), ty);
        assert_eq!(Ty::Bool.subtract(&boolean(true)), boolean(false));
        let modes = Ty::union([string("debug"), string("release")]);
        assert_eq!(modes.subtract(&string("debug")), string("release"));
        assert_eq!(modes.subtract(&Ty::String), Ty::Never);
        assert_eq!(Ty::Int.intersect(&Ty::Float), Ty::Never);
    }

    #[test]
    fn literals_are_shown_as_written() {
        assert_eq!(
            Ty::union([string("a\"b"), int(-3), boolean(true), Ty::None]).to_string(),
            "\"a\\\"b\" | -3 | true | None"
        );
    }

    fn object(fields: &[(&str, Ty)]) -> Ty {
        Ty::Object(Arc::new(ObjectTy::new(
            fields
                .iter()
                .map(|(name, ty)| (Arc::from(*name), ty.clone()))
                .collect(),
        )))
    }

    #[test]
    fn objects_fit_field_by_field() {
        let git = object(&[("kind", string("git"))]);
        let tar = object(&[("kind", string("tar"))]);
        let any = object(&[("kind", Ty::String)]);
        assert!(git.fits(&any));
        assert!(!any.fits(&git));
        assert!(!git.fits(&tar));
        assert!(!git.fits(&object(&[("other", Ty::String)])));
        assert_eq!(git.widen(), any);
        assert_eq!(Ty::union([git.clone(), any.clone()]), any);
        let either = Ty::union([git, tar]);
        assert_eq!(either.to_string(), r#"{ kind: "git" } | { kind: "tar" }"#);
        assert_eq!(
            Ty::Object(either.as_object().expect("one shape")).to_string(),
            r#"{ kind: "git" | "tar" }"#
        );
        let mixed = Ty::union([any, object(&[("name", Ty::String)])]);
        assert!(mixed.as_object().is_none());
        assert!(
            Ty::union([Ty::Int, Ty::empty_object()])
                .as_object()
                .is_none()
        );
    }

    #[test]
    fn what_may_be_equal() {
        assert!(int(3).may_equal(&int(4)));
        assert!(Ty::Int.may_equal(&Ty::Float));
        assert!(!Ty::Int.may_equal(&Ty::Bool));
        assert!(Ty::union([Ty::Int, Ty::None]).may_equal(&Ty::None));
        assert!(Ty::List(Arc::new(Ty::Int)).may_equal(&Ty::List(Arc::new(Ty::String))));
    }
}
