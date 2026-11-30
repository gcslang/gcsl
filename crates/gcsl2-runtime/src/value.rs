//! Values.

use std::fmt::{self, Write as _};
use std::sync::Arc;

use crate::float::Float;
use crate::int::Int;
use crate::lazy::Lazy;

/// A value a program computes.
#[derive(Clone, Debug)]
pub enum Value {
    /// An integer.
    Int(Int),
    /// A float.
    Float(Float),
    /// `true` or `false`.
    Bool(bool),
    /// Text: a sequence of Unicode code points.
    String(Arc<str>),
    /// `none`.
    None,
    /// An object.
    Object(Object),
}

/// A field's name.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct FieldName {
    /// The name itself.
    pub name: Arc<str>,
    /// The name as it is written in source: in backticks if it must be.
    /// The runtime knows nothing of syntax, so the checker supplies it.
    pub written: Arc<str>,
}

/// The names of an object's fields, in order. Objects of one type share
/// one shape.
#[derive(Clone, PartialEq, Eq, Hash, Debug, Default)]
pub struct Shape {
    fields: Box<[FieldName]>,
}

impl Shape {
    /// A shape with `fields`, in order.
    pub fn new(fields: impl Into<Box<[FieldName]>>) -> Self {
        Self {
            fields: fields.into(),
        }
    }

    /// The fields' names, in order.
    pub fn fields(&self) -> &[FieldName] {
        &self.fields
    }
}

/// An object: named fields, each holding a value that may not be computed
/// yet.
///
/// An object never changes once made, and has no identity of its own. Its
/// fields are computed the first time they are needed, and at most once,
/// however many objects share them: a copy made by a spread shares the
/// original's fields.
#[derive(Clone, Debug)]
pub struct Object(Arc<ObjectData>);

#[derive(Debug)]
struct ObjectData {
    shape: Arc<Shape>,
    fields: Box<[Lazy]>,
}

/// Takes nested objects apart without recursing, so that dropping one
/// nested however deeply cannot overflow the stack. Each object this one
/// alone holds has its fields taken out before it is dropped, so that its
/// own `drop` has nothing to do.
impl Drop for ObjectData {
    fn drop(&mut self) {
        let mut fields = std::mem::take(&mut self.fields).into_vec();
        while let Some(field) = fields.pop() {
            if let Some(Value::Object(object)) = field.into_unique_value()
                && let Ok(mut data) = Arc::try_unwrap(object.0)
            {
                fields.extend(std::mem::take(&mut data.fields).into_vec());
            }
        }
    }
}

impl Object {
    pub(crate) fn new(shape: Arc<Shape>, fields: Box<[Lazy]>) -> Self {
        debug_assert_eq!(shape.fields().len(), fields.len(), "one value per field");
        Self(Arc::new(ObjectData { shape, fields }))
    }

    /// The object's shape.
    pub fn shape(&self) -> &Shape {
        &self.0.shape
    }

    pub(crate) fn fields(&self) -> &[Lazy] {
        &self.0.fields
    }

    /// The value of the field at `index`, if it has been computed.
    pub fn field(&self, index: usize) -> Option<Value> {
        self.0.fields.get(index)?.value()
    }

    /// The value of the field named `name`, if there is one and it has been
    /// computed.
    pub fn get(&self, name: &str) -> Option<Value> {
        let index = self
            .shape()
            .fields()
            .iter()
            .position(|field| &*field.name == name)?;
        self.field(index)
    }

    /// Whether the object has no fields.
    pub fn is_empty(&self) -> bool {
        self.0.fields.is_empty()
    }
}

impl Value {
    /// Whether the value is the empty object, `{}`, which is what a block
    /// with nothing to give gives.
    pub fn is_empty_object(&self) -> bool {
        matches!(self, Value::Object(object) if object.is_empty())
    }

    /// The text the value stands for in a string it is interpolated into,
    /// if it has one: a string's own text, or a number or boolean as it is
    /// written.
    pub fn to_text(&self) -> Option<String> {
        match self {
            Value::String(text) => Some(text.to_string()),
            Value::Int(value) => Some(value.to_string()),
            Value::Float(value) => Some(value.to_string()),
            Value::Bool(value) => Some(value.to_string()),
            Value::None | Value::Object(_) => None,
        }
    }
}

/// Writes `text` as a string literal that stands for it: in quotes, with
/// escapes for quotes, backslashes and control characters, and braces
/// doubled so that they are not read as interpolations.
fn write_string_literal(f: &mut impl fmt::Write, text: &str) -> fmt::Result {
    f.write_char('"')?;
    for c in text.chars() {
        match c {
            '"' => f.write_str("\\\"")?,
            '\\' => f.write_str("\\\\")?,
            '\n' => f.write_str("\\n")?,
            '\r' => f.write_str("\\r")?,
            '\t' => f.write_str("\\t")?,
            '{' => f.write_str("{{")?,
            '}' => f.write_str("}}")?,
            c if c.is_control() => write!(f, "\\u{{{:X}}}", u32::from(c))?,
            c => f.write_char(c)?,
        }
    }
    f.write_char('"')
}

/// Shows a value in its debug form, as it would be written: `{ a = 1; b =
/// "x" }`.
///
/// The value must have been computed in full, as [`evaluate`] does; a field
/// that has not been computed shows as `…`. Writing does not recurse, so
/// values nested however deeply can be shown.
///
/// [`evaluate`]: crate::evaluate
impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        /// What is left to write, last first.
        enum Piece {
            Value(Value),
            Text(String),
        }

        let mut pieces = vec![Piece::Value(self.clone())];
        while let Some(piece) = pieces.pop() {
            let value = match piece {
                Piece::Text(text) => {
                    f.write_str(&text)?;
                    continue;
                }
                Piece::Value(value) => value,
            };
            match value {
                Value::Int(value) => write!(f, "{value}")?,
                Value::Float(value) => write!(f, "{value}")?,
                Value::Bool(value) => write!(f, "{value}")?,
                Value::String(text) => write_string_literal(f, &text)?,
                Value::None => f.write_str("none")?,
                Value::Object(object) if object.is_empty() => f.write_str("{}")?,
                Value::Object(object) => {
                    // Pushed in reverse, so that they are written in order.
                    pieces.push(Piece::Text(" }".to_owned()));
                    let fields = object.shape().fields().iter().zip(object.fields());
                    for (index, (name, field)) in fields.enumerate().rev() {
                        pieces.push(match field.value() {
                            Some(value) => Piece::Value(value),
                            None => Piece::Text("…".to_owned()),
                        });
                        let separator = if index == 0 { "{ " } else { "; " };
                        let mut label = separator.to_owned();
                        write!(label, "{} = ", name.written)?;
                        pieces.push(Piece::Text(label));
                    }
                }
            }
        }
        Ok(())
    }
}
