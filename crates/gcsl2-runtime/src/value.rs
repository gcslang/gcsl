//! Values.

use std::fmt;

use crate::float::Float;
use crate::int::Int;

/// A value a program computes.
#[derive(Clone, PartialEq, Debug)]
pub enum Value {
    /// An integer.
    Int(Int),
    /// A float.
    Float(Float),
    /// `true` or `false`.
    Bool(bool),
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::Int(value) => write!(f, "{value}"),
            Value::Float(value) => write!(f, "{value}"),
            Value::Bool(value) => write!(f, "{value}"),
        }
    }
}
