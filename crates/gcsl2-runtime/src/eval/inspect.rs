//! Inspection shares the host's answers about identities and callables.

use super::{Lazy, Machine, Need, Value};
use crate::ir::SlotRef;
use crate::{Builtin, Function};

impl Machine<'_> {
    pub(super) fn inspect_identity(&self, input: SlotRef) -> Value {
        let lazy = self.env().slot(self.program, input);
        let hash = self
            .graph
            .identities
            .of(lazy, Need::Lazy)
            .expect("a value has an origin");
        let mut hex = String::with_capacity(hash.len() * 2);
        crate::value::write_hex(&mut hex, &hash).expect("writing a string");
        Value::from(hex)
    }

    pub(super) fn identical(&self, a: Value, b: Value) -> bool {
        let contents = |value| {
            self.graph
                .identities
                .of(&Lazy::done(value), Need::Complete)
                .expect("the primitive needs its inputs in full")
        };
        contents(a) == contents(b)
    }

    pub(super) fn inspect_callable(&self, builtin: Builtin, function: &Function) -> Value {
        match builtin {
            Builtin::InspectOrdered => Value::Bool(
                self.program
                    .body(function.body())
                    .shape()
                    .is_some_and(|shape| shape.ordered),
            ),
            Builtin::InspectPure => Value::Bool(self.graph.callable_is_pure(function)),
            _ => unreachable!("a callable inspection"),
        }
    }
}
