//! Typed host operations and conversions at the host boundary.

use std::any::TypeId;
use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use crate::{
    Answer, Callable, Failure, Float, Handle, HostData, Int, Need, Operation, OperationCall,
    Pending, Program, Value, View,
};

/// A type a typed binding accepts or gives, which the loader checks
/// against the operation's declaration when the program loads: see
/// [`OperationSignature`]. A declared type must fit what a binding
/// accepts, and what it gives must fit the declared result.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum HostType {
    /// Whatever comes: not checked when the program loads, only when a
    /// value arrives. As a result or an error, anywhere in it.
    Unchecked,
    /// Any value.
    Any,
    /// `none`.
    None,
    /// A `Bool`.
    Bool,
    /// An `Int`.
    Int,
    /// A `Float`.
    Float,
    /// A `String`.
    String,
    /// `Bytes`.
    Bytes,
    /// Any callable.
    Callable,
    /// The empty object, `{}`.
    Empty,
    /// A list of this.
    List(Box<HostType>),
    /// This, or `none`.
    Optional(Box<HostType>),
    /// An object whose fields, keyed by strings, are each this.
    StringMap(Box<HostType>),
    /// The `extern type` the Rust data type `rust` is bound to with
    /// [`crate::Bindings::extern_type`]; `name` is the Rust type's, for
    /// messages.
    Extern {
        /// The Rust data type.
        rust: TypeId,
        /// Its name.
        name: &'static str,
    },
    /// A type the program declares, by its `module:name`, as in
    /// `"io:Error::Io"`.
    Declared(&'static str),
    /// Nothing: what an operation that cannot throw throws.
    Never,
}

impl HostType {
    /// The extern type bound to the Rust data type `T`.
    pub fn of_extern<T: HostData>() -> Self {
        Self::Extern {
            rust: TypeId::of::<T>(),
            name: std::any::type_name::<T>(),
        }
    }

    /// Whether it is, or holds, [`HostType::Unchecked`].
    pub(crate) fn unchecked(&self) -> bool {
        match self {
            Self::Unchecked => true,
            Self::List(item) | Self::Optional(item) | Self::StringMap(item) => item.unchecked(),
            _ => false,
        }
    }
}

/// A value cannot be converted at the host boundary.
#[derive(Clone, Debug)]
pub struct Mismatch(String);

impl Mismatch {
    /// Describes what the host conversion expected.
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for Mismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Mismatch {}

/// An argument that a host function can receive.
pub trait FromGcsl: Sized {
    /// How far the evaluator prepares this argument before the callback.
    const NEED: Need;

    /// The argument type this conversion accepts.
    fn accepts() -> HostType;

    /// Converts an argument prepared according to [`Self::NEED`].
    fn from_gcsl(handle: &Handle) -> Result<Self, Mismatch>;
}

/// A result that a host function can supply.
pub trait IntoGcsl {
    /// The result type this conversion supplies.
    fn gives() -> HostType;

    /// Converts this result in the calling program.
    fn into_gcsl(self, program: &Program) -> Result<Value, Mismatch>;
}

/// An error a typed operation can return.
pub trait IntoError {
    /// The declared `module:Error::Member`, if the type is known at load.
    fn error_type() -> Option<&'static str> {
        None
    }

    /// Makes the error answer in the calling program.
    fn into_error(self, program: &Program) -> Result<Answer, Mismatch>;
}

impl IntoError for Value {
    fn into_error(self, _: &Program) -> Result<Answer, Mismatch> {
        Ok(Answer::Error(self))
    }
}

impl IntoError for Failure {
    fn into_error(self, _: &Program) -> Result<Answer, Mismatch> {
        Ok(Answer::Failure(self))
    }
}

/// The types a typed binding accepts and gives.
#[derive(Debug)]
pub struct OperationSignature {
    /// The host's parameter types.
    pub params: Vec<HostType>,
    /// The host's result type: [`HostType::Unchecked`] if it is known only
    /// when the binding answers.
    pub result: HostType,
    /// The host's error type: [`HostType::Never`] if it throws none, and
    /// [`HostType::Unchecked`] if it is known only when it does.
    pub throws: HostType,
}

/// A Rust function that can be bound as an operation. `Args` identifies
/// its parameter and return types and whether it takes a call argument.
pub trait IntoOperation<Args> {
    /// Wraps the function in a raw operation with a load-time signature.
    fn into_operation(self) -> impl Operation;
}

trait Reply {
    fn result() -> HostType;
    fn throws() -> HostType;
    fn answer(self, program: &Program) -> Result<Answer, Mismatch>;
}

impl<T: IntoGcsl> Reply for T {
    fn result() -> HostType {
        T::gives()
    }
    fn throws() -> HostType {
        HostType::Never
    }
    fn answer(self, program: &Program) -> Result<Answer, Mismatch> {
        self.into_gcsl(program).map(Answer::Value)
    }
}

impl<T: IntoGcsl, E: IntoError> Reply for Result<T, E> {
    fn result() -> HostType {
        T::gives()
    }
    fn throws() -> HostType {
        E::error_type().map_or(HostType::Unchecked, HostType::Declared)
    }
    fn answer(self, program: &Program) -> Result<Answer, Mismatch> {
        match self {
            Ok(value) => value.into_gcsl(program).map(Answer::Value),
            Err(error) => error.into_error(program),
        }
    }
}

macro_rules! dynamic_reply {
    ($ty:ty, $answer:expr) => {
        impl Reply for $ty {
            fn result() -> HostType {
                HostType::Unchecked
            }
            fn throws() -> HostType {
                HostType::Unchecked
            }
            fn answer(self, _: &Program) -> Result<Answer, Mismatch> {
                Ok($answer(self))
            }
        }
    };
}

dynamic_reply!(Pending, Answer::Pending);
dynamic_reply!(Answer, std::convert::identity);

struct TypedOperation<F> {
    call: F,
    needs: &'static [Need],
    signature: fn() -> OperationSignature,
}

/// What a typed binding could not convert: the argument at a position,
/// which the program gave, or the callback's answer, which the host did.
enum Refusal {
    Argument(usize, Mismatch),
    Answer(Mismatch),
}

impl<F> Operation for TypedOperation<F>
where
    F: Fn(&OperationCall<'_>) -> Result<Answer, Refusal> + Send + Sync + 'static,
{
    fn call(&self, call: &OperationCall<'_>) -> Answer {
        match (self.call)(call) {
            Ok(answer) => answer,
            Err(Refusal::Argument(index, mismatch)) => call.argument_not_taken(index, mismatch),
            Err(Refusal::Answer(mismatch)) => call.mismatch(mismatch),
        }
    }

    fn needs(&self) -> &[Need] {
        self.needs
    }

    fn signature(&self) -> Option<OperationSignature> {
        Some((self.signature)())
    }
}

macro_rules! operations {
    ($($param:ident $index:literal),*) => {
        impl<F, R, $($param,)*> IntoOperation<((), ($($param,)*), R)> for F
        where
            F: Fn($($param),*) -> R + Send + Sync + 'static,
            R: Reply,
            $($param: FromGcsl,)*
        {
            fn into_operation(self) -> impl Operation {
                TypedOperation {
                    call: move |call: &OperationCall<'_>| {
                        self($($param::from_gcsl(&call.args()[$index].trusted())
                            .map_err(|mismatch| Refusal::Argument($index, mismatch))?),*)
                            .answer(call.program())
                            .map_err(Refusal::Answer)
                    },
                    needs: &[$($param::NEED),*],
                    signature: || OperationSignature {
                        params: vec![$($param::accepts()),*],
                        result: R::result(),
                        throws: R::throws(),
                    },
                }
            }
        }

        impl<F, R, $($param,)*> IntoOperation<(bool, ($($param,)*), R)> for F
        where
            F: Fn(&OperationCall<'_>, $($param),*) -> R + Send + Sync + 'static,
            R: Reply,
            $($param: FromGcsl,)*
        {
            fn into_operation(self) -> impl Operation {
                TypedOperation {
                    call: move |call: &OperationCall<'_>| {
                        self(call, $($param::from_gcsl(&call.args()[$index].trusted())
                            .map_err(|mismatch| Refusal::Argument($index, mismatch))?),*)
                            .answer(call.program())
                            .map_err(Refusal::Answer)
                    },
                    needs: &[$($param::NEED),*],
                    signature: || OperationSignature {
                        params: vec![$($param::accepts()),*],
                        result: R::result(),
                        throws: R::throws(),
                    },
                }
            }
        }
    };
}

operations!();
operations!(A 0);
operations!(A 0, B 1);
operations!(A 0, B 1, C 2);
operations!(A 0, B 1, C 2, D 3);
operations!(A 0, B 1, C 2, D 3, E 4);
operations!(A 0, B 1, C 2, D 3, E 4, G 5);
operations!(A 0, B 1, C 2, D 3, E 4, G 5, H 6);
operations!(A 0, B 1, C 2, D 3, E 4, G 5, H 6, I 7);

macro_rules! scalar {
    ($rust:ty, $ty:ident, $from:expr, $into:expr) => {
        impl FromGcsl for $rust {
            const NEED: Need = Need::Look;
            fn accepts() -> HostType {
                HostType::$ty
            }
            fn from_gcsl(handle: &Handle) -> Result<Self, Mismatch> {
                handle
                    .value()
                    .map(Value::plain)
                    .and_then($from)
                    .ok_or_else(|| {
                        Mismatch::new(concat!(
                            "expected a value representable as ",
                            stringify!($rust)
                        ))
                    })
            }
        }
        impl IntoGcsl for $rust {
            fn gives() -> HostType {
                HostType::$ty
            }
            fn into_gcsl(self, _: &Program) -> Result<Value, Mismatch> {
                $into(self)
            }
        }
    };
}

scalar!(
    bool,
    Bool,
    |value| match value {
        Value::Bool(value) => Some(value),
        _ => None,
    },
    |value| Ok(Value::Bool(value))
);
scalar!(
    i64,
    Int,
    |value| match value {
        Value::Int(value) => value.to_i64(),
        _ => None,
    },
    |value| Ok(Value::Int(Int::from(value)))
);
scalar!(
    Int,
    Int,
    |value| match value {
        Value::Int(value) => Some(value),
        _ => None,
    },
    |value| Ok(Value::Int(value))
);
scalar!(
    f64,
    Float,
    |value| match value {
        Value::Float(value) => Some(value.get()),
        _ => None,
    },
    |value| Float::new(value)
        .map(Value::Float)
        .ok_or_else(|| Mismatch::new("expected a finite float"))
);
scalar!(
    Float,
    Float,
    |value| match value {
        Value::Float(value) => Some(value),
        _ => None,
    },
    |value| Ok(Value::Float(value))
);
scalar!(
    String,
    String,
    |value| match value {
        Value::String(value) => Some(value.to_string()),
        _ => None,
    },
    |value: String| Ok(Value::String(value.into()))
);
scalar!(
    Arc<str>,
    String,
    |value| match value {
        Value::String(value) => Some(value),
        _ => None,
    },
    |value| Ok(Value::String(value))
);

// `Bytes`, which a `Vec<u8>` is, not a list: `u8` is no type of GCSL's.
scalar!(
    Vec<u8>,
    Bytes,
    |value| match value {
        Value::Bytes(bytes) => Some(bytes.to_vec()),
        _ => None,
    },
    |value: Vec<u8>| Ok(Value::Bytes(value.into()))
);
scalar!(
    Arc<[u8]>,
    Bytes,
    |value| match value {
        Value::Bytes(bytes) => Some(bytes),
        _ => None,
    },
    |value| Ok(Value::Bytes(value))
);

impl IntoGcsl for &[u8] {
    fn gives() -> HostType {
        HostType::Bytes
    }
    fn into_gcsl(self, _: &Program) -> Result<Value, Mismatch> {
        Ok(Value::Bytes(self.into()))
    }
}

impl IntoGcsl for &str {
    fn gives() -> HostType {
        HostType::String
    }
    fn into_gcsl(self, _: &Program) -> Result<Value, Mismatch> {
        Ok(Value::String(self.into()))
    }
}

impl IntoGcsl for () {
    fn gives() -> HostType {
        HostType::Empty
    }
    fn into_gcsl(self, _: &Program) -> Result<Value, Mismatch> {
        Ok(Value::object(std::iter::empty::<(&str, Value)>()))
    }
}

impl FromGcsl for Handle {
    const NEED: Need = Need::Lazy;
    fn accepts() -> HostType {
        HostType::Any
    }
    fn from_gcsl(handle: &Handle) -> Result<Self, Mismatch> {
        Ok(handle.clone())
    }
}

impl FromGcsl for Callable {
    const NEED: Need = Need::Lazy;
    fn accepts() -> HostType {
        HostType::Callable
    }
    fn from_gcsl(handle: &Handle) -> Result<Self, Mismatch> {
        handle.callable()
    }
}

impl FromGcsl for Value {
    const NEED: Need = Need::Complete;
    fn accepts() -> HostType {
        HostType::Any
    }
    fn from_gcsl(handle: &Handle) -> Result<Self, Mismatch> {
        handle
            .value()
            .ok_or_else(|| Mismatch::new("expected a computed value"))
    }
}

impl IntoGcsl for Value {
    /// Any value fits only a declared `Any`, so a `Value` is checked when
    /// it is given, not when the program loads.
    fn gives() -> HostType {
        HostType::Unchecked
    }
    fn into_gcsl(self, _: &Program) -> Result<Value, Mismatch> {
        Ok(self)
    }
}

impl<T: FromGcsl> FromGcsl for Vec<T> {
    const NEED: Need = Need::Parts(&T::NEED);
    fn accepts() -> HostType {
        HostType::List(Box::new(T::accepts()))
    }
    fn from_gcsl(handle: &Handle) -> Result<Self, Mismatch> {
        let Some(View::List(items)) = handle.plain_view() else {
            return Err(Mismatch::new("expected a list"));
        };
        items.iter().map(T::from_gcsl).collect()
    }
}

impl<T: IntoGcsl> IntoGcsl for Vec<T> {
    fn gives() -> HostType {
        HostType::List(Box::new(T::gives()))
    }
    fn into_gcsl(self, program: &Program) -> Result<Value, Mismatch> {
        self.into_iter()
            .map(|value| value.into_gcsl(program))
            .collect::<Result<Vec<_>, _>>()
            .map(Value::list)
    }
}

impl<T: FromGcsl> FromGcsl for Option<T> {
    const NEED: Need = match T::NEED {
        Need::Lazy => Need::Look,
        need => need,
    };
    fn accepts() -> HostType {
        HostType::Optional(Box::new(T::accepts()))
    }
    fn from_gcsl(handle: &Handle) -> Result<Self, Mismatch> {
        if matches!(handle.value(), Some(Value::None)) {
            Ok(None)
        } else {
            T::from_gcsl(handle).map(Some)
        }
    }
}

impl<T: IntoGcsl> IntoGcsl for Option<T> {
    fn gives() -> HostType {
        HostType::Optional(Box::new(T::gives()))
    }
    fn into_gcsl(self, program: &Program) -> Result<Value, Mismatch> {
        self.map_or(Ok(Value::None), |value| value.into_gcsl(program))
    }
}

impl<T: FromGcsl> FromGcsl for BTreeMap<String, T> {
    const NEED: Need = Need::Parts(&T::NEED);
    fn accepts() -> HostType {
        HostType::StringMap(Box::new(T::accepts()))
    }
    fn from_gcsl(handle: &Handle) -> Result<Self, Mismatch> {
        let Some(View::Object(fields)) = handle.plain_view() else {
            return Err(Mismatch::new("expected an object"));
        };
        fields
            .into_iter()
            .map(|(key, value)| {
                let name = key
                    .as_name()
                    .ok_or_else(|| Mismatch::new("expected a string key"))?;
                Ok((name.to_owned(), T::from_gcsl(&value)?))
            })
            .collect()
    }
}

impl<T: IntoGcsl> IntoGcsl for BTreeMap<String, T> {
    fn gives() -> HostType {
        HostType::StringMap(Box::new(T::gives()))
    }
    fn into_gcsl(self, program: &Program) -> Result<Value, Mismatch> {
        self.into_iter()
            .map(|(key, value)| Ok((key, value.into_gcsl(program)?)))
            .collect::<Result<Vec<_>, _>>()
            .map(Value::object)
    }
}

impl<T: HostData> FromGcsl for Arc<T> {
    const NEED: Need = Need::Look;
    fn accepts() -> HostType {
        HostType::of_extern::<T>()
    }
    fn from_gcsl(handle: &Handle) -> Result<Self, Mismatch> {
        let Some(View::Extern(value)) = handle.plain_view() else {
            return Err(Mismatch::new("expected extern data"));
        };
        let data: Arc<dyn std::any::Any + Send + Sync> = value.data().clone();
        data.downcast()
            .map_err(|_| Mismatch::new("extern data has the wrong Rust type"))
    }
}

impl<T: HostData> IntoGcsl for Arc<T> {
    fn gives() -> HostType {
        HostType::of_extern::<T>()
    }
    fn into_gcsl(self, program: &Program) -> Result<Value, Mismatch> {
        program
            .wrap(self)
            .map_err(|error| Mismatch::new(error.to_string()))
    }
}
