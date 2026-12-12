//! Reflection reads type values, including those passed through variables.
//! No value of the type or implementation of a method is evaluated.

use std::sync::Arc;

use super::{Machine, Value};
use crate::Builtin;
use crate::types::{RtNamed, RtType, TypeDefKind};
use crate::value::local_type_name;

impl Machine<'_> {
    pub(super) fn inspect_type(&self, builtin: Builtin, value: Value) -> Value {
        let Value::Type(ty) = value.plain() else {
            unreachable!("the inspection argument is a type")
        };
        if builtin == Builtin::InspectName {
            // An alias has a name of its own, even though it has the same
            // fields and members as the type that it names.
            return match &*ty {
                RtType::Named(named) => {
                    Value::String(self.program.type_def(named.def).name.clone())
                }
                RtType::Implicit(member) => Value::String(member.name.clone()),
                _ => Value::None,
            };
        }
        let ty = self.program.inspected_base(&ty);
        match builtin {
            Builtin::InspectFields => match &ty {
                RtType::Object(object) => {
                    Value::object(object.fields.iter().filter_map(|(key, _, field)| {
                        Some((key.as_name()?, Value::Type(Arc::new(field.clone()))))
                    }))
                }
                _ => Value::None,
            },
            Builtin::InspectMembers => {
                let members = match &ty {
                    RtType::Named(named) => self.program.enum_members(named.def),
                    _ => &[],
                };
                Value::list(members.iter().map(|&def| {
                    let name = local_type_name(&self.program.type_def(def).name);
                    Value::Type(Arc::new(RtType::Named(Arc::new(RtNamed {
                        def,
                        name: name.into(),
                        args: Vec::new(),
                    }))))
                }))
            }
            Builtin::InspectPayload => match &ty {
                RtType::Named(named)
                    if matches!(
                        self.program.type_def(named.def).kind,
                        TypeDefKind::Distinct(_) | TypeDefKind::Member { .. }
                    ) =>
                {
                    Value::Type(Arc::new(self.program.payload(named)))
                }
                RtType::Implicit(member) => Value::Type(Arc::new(member.payload.clone())),
                _ => Value::None,
            },
            _ => unreachable!("a unary type inspection"),
        }
    }

    pub(super) fn inspect_implements(&self, ty: Value, target: Value) -> Value {
        let (Value::Type(ty), Value::Type(target)) = (ty.plain(), target.plain()) else {
            unreachable!("both inspection arguments are types")
        };
        Value::Bool(self.program.implements_trait(&ty, &target))
    }
}
