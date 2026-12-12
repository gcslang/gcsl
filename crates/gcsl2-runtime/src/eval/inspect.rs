//! Inspection shares the host's answers about identities and callables.

use super::{Lazy, Machine, Need, Value};
use crate::ir::SlotRef;
use crate::value::{FieldName, Object, Shape};
use crate::{Builtin, Function};
use std::sync::Arc;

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

    pub(super) fn inspect_property(
        &self,
        function: Value,
        property: Value,
        span: gcsl2_diagnostics::Span,
    ) -> Result<Value, crate::EvalError> {
        let (Value::Function(f), Value::Extern(p)) = (function.plain(), property.plain()) else {
            unreachable!("the primitive takes a callable and a property")
        };
        let p = (p.data().as_ref() as &dyn std::any::Any)
            .downcast_ref::<crate::PropertyData>()
            .expect("only a property declaration makes a Property");
        let (fragment, body) = f.body();
        if let Some(record) = self.program.fragment(fragment).properties(body)
            && let Some(place) = p.place()
            && let Some(index) = record.declarations.iter().position(|decl| *decl == place)
        {
            let values = self.graph.properties_for(fragment, record, span)?;
            return Ok(values[index].1.clone());
        }
        Ok(if p.repeated() {
            Value::list([])
        } else {
            Value::None
        })
    }

    pub(super) fn inspect_callable(&self, builtin: Builtin, function: &Function) -> Value {
        let (fragment, body) = function.body();
        let metadata = || self.program.fragment(fragment).inspected_body(body);
        match builtin {
            Builtin::InspectDefinition => {
                let Some(span) = self.program.body(function.body()).definition() else {
                    return Value::None;
                };
                let (directory, file, line) = self.program.location(span).unwrap_or_default();
                let (kind, name) = function.definition_name();
                Value::object([
                    ("kind", Value::from(kind)),
                    ("name", Value::from(name)),
                    ("directory", Value::from(directory)),
                    ("file", Value::from(file)),
                    ("line", Value::from(line)),
                ])
            }
            Builtin::InspectParameters => Value::list(
                metadata()
                    .into_iter()
                    .flat_map(|info| &info.signature.params)
                    .map(|(name, ty, default)| {
                        Value::object([
                            ("name", Value::String(name.clone())),
                            ("type", Value::Type(Arc::new(ty.clone()))),
                            ("hasDefault", Value::Bool(*default)),
                        ])
                    }),
            ),
            Builtin::InspectThrows => Value::Type(Arc::new(
                metadata().map_or(crate::types::RtType::Never, |info| {
                    info.signature.throws.clone()
                }),
            )),
            Builtin::InspectArgs => {
                let captures = self.program.body(function.body()).outer_captures();
                let (fields, values): (Vec<_>, Vec<_>) = metadata()
                    .into_iter()
                    .flat_map(|info| &info.fixed)
                    .map(|(name, slot)| {
                        let index = captures
                            .binary_search(&SlotRef::local(*slot))
                            .expect("the thunk captures its arguments");
                        (
                            FieldName::keyed(name.clone().into()),
                            function.outer()[index].clone(),
                        )
                    })
                    .unzip();
                Value::Object(Object::new(
                    Arc::new(Shape::new(fields)),
                    values.into_boxed_slice(),
                ))
            }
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
