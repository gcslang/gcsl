//! Types.

use std::fmt;
use std::sync::Arc;

use gcsl2_runtime::ir::NumKind;
use gcsl2_runtime::{FieldName, Shape};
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
    /// Objects with these fields.
    Object(Arc<ObjectTy>),
    /// The type of an expression that is already wrong.
    Error,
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

    pub(crate) fn num_kind(&self) -> Option<NumKind> {
        match self {
            Ty::Int => Some(NumKind::Int),
            Ty::Float => Some(NumKind::Float),
            Ty::Bool | Ty::String | Ty::Object(_) | Ty::Error => None,
        }
    }

    /// The type with an article, as diagnostics mention it.
    pub(crate) fn with_article(&self) -> String {
        match self {
            Ty::Int => "an `Int`".to_owned(),
            Ty::Float => "a `Float`".to_owned(),
            Ty::Bool => "a `Bool`".to_owned(),
            Ty::String => "a `String`".to_owned(),
            Ty::Object(_) => format!("an object, `{self}`"),
            Ty::Error => "an error".to_owned(),
        }
    }
}

impl fmt::Display for Ty {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Ty::Int => f.write_str("Int"),
            Ty::Float => f.write_str("Float"),
            Ty::Bool => f.write_str("Bool"),
            Ty::String => f.write_str("String"),
            Ty::Error => f.write_str("{error}"),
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
