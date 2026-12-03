//! The primitives supplied by the runtime.

use std::sync::Arc;

use crate::{Int, Need, Value, types::RtType};

/// A primitive that an `extern "builtin" fn` can declare.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Builtin {
    /// The debug form of a complete value.
    DebugString,
    /// The number of items in a list.
    ListLength,
    /// The number of code points in a string.
    StringLength,
}

struct Primitive {
    name: &'static str,
    need: Need,
    signature: fn() -> (RtType, RtType),
    run: fn(Value) -> Value,
}

const PRIMITIVES: [Primitive; 3] = [
    Primitive {
        name: "debugString",
        need: Need::Complete,
        signature: || (RtType::Any, RtType::String),
        run: |value| Value::String(value.to_string().into()),
    },
    Primitive {
        name: "listLength",
        need: Need::Look,
        signature: || (RtType::List(Arc::new(RtType::Any)), RtType::Int),
        run: |value| match value.plain() {
            Value::List(list) => length(list.len()),
            _ => unreachable!("the checker guarantees a list"),
        },
    },
    Primitive {
        name: "stringLength",
        need: Need::Look,
        signature: || (RtType::String, RtType::Int),
        run: |value| match value.plain() {
            Value::String(text) => length(text.chars().count()),
            _ => unreachable!("the checker guarantees a string"),
        },
    },
];

impl Builtin {
    /// The primitive declared under `name`.
    pub fn named(name: &str) -> Option<Self> {
        [Self::DebugString, Self::ListLength, Self::StringLength]
            .into_iter()
            .find(|builtin| builtin.name() == name)
    }

    fn primitive(self) -> &'static Primitive {
        &PRIMITIVES[self as usize]
    }

    /// The stable name within this set of primitives.
    pub fn name(self) -> &'static str {
        self.primitive().name
    }

    /// The parameter and result types of this primitive.
    pub fn signature(self) -> (RtType, RtType) {
        (self.primitive().signature)()
    }

    pub(crate) fn need(self) -> Need {
        self.primitive().need
    }

    pub(crate) fn run(self, value: Value) -> Value {
        (self.primitive().run)(value)
    }
}

fn length(count: usize) -> Value {
    Value::Int(Int::from(i64::try_from(count).expect("lengths fit an Int")))
}
