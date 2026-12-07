//! Typed host operations and conversions at the host boundary.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use gcsl2_runtime::types::RtObject;

use crate::{
    Answer, Callable, Failure, Float, Handle, HostData, HostTypes, Int, Need, Operation,
    OperationCall, Pending, Program, RtType, Value, View,
};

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
    fn accepts(types: &HostTypes) -> Result<RtType, Mismatch>;

    /// Converts an argument prepared according to [`Self::NEED`].
    fn from_gcsl(handle: &Handle) -> Result<Self, Mismatch>;
}

/// A result that a host function can supply.
pub trait IntoGcsl {
    /// The result type this conversion supplies.
    fn gives(types: &HostTypes) -> Result<RtType, Mismatch>;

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
    pub params: Vec<RtType>,
    /// The host's result type, if known at load.
    pub result: Option<RtType>,
    /// The host's error type, if known at load. `Never` means no error.
    pub throws: Option<RtType>,
}

/// A Rust function that can be bound as an operation. `Args` identifies
/// its parameter and return types and whether it takes a call argument.
pub trait IntoOperation<Args> {
    /// Wraps the function in a raw operation with a load-time signature.
    fn into_operation(self) -> impl Operation;
}

trait Reply {
    fn result(types: &HostTypes) -> Result<Option<RtType>, Mismatch>;
    fn throws(types: &HostTypes) -> Result<Option<RtType>, Mismatch>;
    fn answer(self, program: &Program) -> Result<Answer, Mismatch>;
}

impl<T: IntoGcsl> Reply for T {
    fn result(types: &HostTypes) -> Result<Option<RtType>, Mismatch> {
        T::gives(types).map(Some)
    }
    fn throws(_: &HostTypes) -> Result<Option<RtType>, Mismatch> {
        Ok(Some(RtType::Never))
    }
    fn answer(self, program: &Program) -> Result<Answer, Mismatch> {
        self.into_gcsl(program).map(Answer::Value)
    }
}

impl<T: IntoGcsl, E: IntoError> Reply for Result<T, E> {
    fn result(types: &HostTypes) -> Result<Option<RtType>, Mismatch> {
        T::gives(types).map(Some)
    }
    fn throws(types: &HostTypes) -> Result<Option<RtType>, Mismatch> {
        E::error_type()
            .map(|name| {
                types
                    .declared(name)
                    .cloned()
                    .ok_or_else(|| Mismatch::new(format!("unknown error type `{name}`")))
            })
            .transpose()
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
            fn result(_: &HostTypes) -> Result<Option<RtType>, Mismatch> {
                Ok(None)
            }
            fn throws(_: &HostTypes) -> Result<Option<RtType>, Mismatch> {
                Ok(None)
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
    signature: fn(&HostTypes) -> Result<OperationSignature, Mismatch>,
}

impl<F> Operation for TypedOperation<F>
where
    F: Fn(&OperationCall<'_>) -> Result<Answer, Mismatch> + Send + Sync + 'static,
{
    fn call(&self, call: &OperationCall<'_>) -> Answer {
        (self.call)(call).unwrap_or_else(|mismatch| call.mismatch(mismatch))
    }

    fn needs(&self) -> &[Need] {
        self.needs
    }

    fn signature(&self, types: &HostTypes) -> Result<Option<OperationSignature>, Mismatch> {
        (self.signature)(types).map(Some)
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
                        self($($param::from_gcsl(&call.args()[$index].trusted())?),*).answer(call.program())
                    },
                    needs: &[$($param::NEED),*],
                    signature: |types| Ok(OperationSignature {
                        params: vec![$($param::accepts(types)?),*],
                        result: R::result(types)?,
                        throws: R::throws(types)?,
                    }),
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
                        self(call, $($param::from_gcsl(&call.args()[$index].trusted())?),*).answer(call.program())
                    },
                    needs: &[$($param::NEED),*],
                    signature: |types| Ok(OperationSignature {
                        params: vec![$($param::accepts(types)?),*],
                        result: R::result(types)?,
                        throws: R::throws(types)?,
                    }),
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
            fn accepts(_: &HostTypes) -> Result<RtType, Mismatch> {
                Ok(RtType::$ty)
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
            fn gives(_: &HostTypes) -> Result<RtType, Mismatch> {
                Ok(RtType::$ty)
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

impl IntoGcsl for &str {
    fn gives(_: &HostTypes) -> Result<RtType, Mismatch> {
        Ok(RtType::String)
    }
    fn into_gcsl(self, _: &Program) -> Result<Value, Mismatch> {
        Ok(Value::String(self.into()))
    }
}

impl IntoGcsl for () {
    fn gives(_: &HostTypes) -> Result<RtType, Mismatch> {
        Ok(RtType::Object(Arc::new(RtObject {
            fields: Vec::new(),
            rests: Vec::new(),
        })))
    }
    fn into_gcsl(self, _: &Program) -> Result<Value, Mismatch> {
        Ok(Value::object(std::iter::empty::<(&str, Value)>()))
    }
}

impl FromGcsl for Handle {
    const NEED: Need = Need::Lazy;
    fn accepts(_: &HostTypes) -> Result<RtType, Mismatch> {
        Ok(RtType::Any)
    }
    fn from_gcsl(handle: &Handle) -> Result<Self, Mismatch> {
        Ok(handle.clone())
    }
}

impl FromGcsl for Callable {
    const NEED: Need = Need::Lazy;
    fn accepts(_: &HostTypes) -> Result<RtType, Mismatch> {
        Ok(RtType::AnyCallable)
    }
    fn from_gcsl(handle: &Handle) -> Result<Self, Mismatch> {
        handle.callable()
    }
}

impl FromGcsl for Value {
    const NEED: Need = Need::Complete;
    fn accepts(_: &HostTypes) -> Result<RtType, Mismatch> {
        Ok(RtType::Any)
    }
    fn from_gcsl(handle: &Handle) -> Result<Self, Mismatch> {
        handle
            .value()
            .ok_or_else(|| Mismatch::new("expected a computed value"))
    }
}

impl IntoGcsl for Value {
    fn gives(_: &HostTypes) -> Result<RtType, Mismatch> {
        Ok(RtType::Any)
    }
    fn into_gcsl(self, _: &Program) -> Result<Value, Mismatch> {
        Ok(self)
    }
}

impl<T: FromGcsl> FromGcsl for Vec<T> {
    const NEED: Need = Need::Parts(&T::NEED);
    fn accepts(types: &HostTypes) -> Result<RtType, Mismatch> {
        Ok(RtType::List(Arc::new(T::accepts(types)?)))
    }
    fn from_gcsl(handle: &Handle) -> Result<Self, Mismatch> {
        let Some(View::List(items)) = handle.plain_view() else {
            return Err(Mismatch::new("expected a list"));
        };
        items.iter().map(T::from_gcsl).collect()
    }
}

impl<T: IntoGcsl> IntoGcsl for Vec<T> {
    fn gives(types: &HostTypes) -> Result<RtType, Mismatch> {
        Ok(RtType::List(Arc::new(T::gives(types)?)))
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
    fn accepts(types: &HostTypes) -> Result<RtType, Mismatch> {
        Ok(RtType::union([T::accepts(types)?, RtType::None]))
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
    fn gives(types: &HostTypes) -> Result<RtType, Mismatch> {
        Ok(RtType::union([T::gives(types)?, RtType::None]))
    }
    fn into_gcsl(self, program: &Program) -> Result<Value, Mismatch> {
        self.map_or(Ok(Value::None), |value| value.into_gcsl(program))
    }
}

fn dictionary(ty: RtType) -> RtType {
    RtType::Object(Arc::new(RtObject {
        fields: Vec::new(),
        rests: vec![(RtType::String, ty)],
    }))
}

impl<T: FromGcsl> FromGcsl for BTreeMap<String, T> {
    const NEED: Need = Need::Parts(&T::NEED);
    fn accepts(types: &HostTypes) -> Result<RtType, Mismatch> {
        Ok(RtType::StringMap(Arc::new(T::accepts(types)?)))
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
    fn gives(types: &HostTypes) -> Result<RtType, Mismatch> {
        Ok(dictionary(T::gives(types)?))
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
    fn accepts(types: &HostTypes) -> Result<RtType, Mismatch> {
        types
            .external::<T>()
            .cloned()
            .ok_or_else(|| Mismatch::new("no extern type is bound for this Rust data type"))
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
    fn gives(types: &HostTypes) -> Result<RtType, Mismatch> {
        <Self as FromGcsl>::accepts(types)
    }
    fn into_gcsl(self, program: &Program) -> Result<Value, Mismatch> {
        program
            .wrap(self)
            .map_err(|error| Mismatch::new(error.to_string()))
    }
}
