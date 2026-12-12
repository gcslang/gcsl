//! Reflection reads type values, including those passed through variables.
//! No value of the type or implementation of a method is evaluated.

use std::sync::Arc;

use super::{Machine, Value};
use crate::Builtin;
use crate::ir::Program;
use crate::types::{InspectedImpl, RtNamed, RtType, TypeDefKind};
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
        let RtType::Named(named) = self.program.inspected_base(&target) else {
            return Value::Bool(false);
        };
        let Some(info) = self.program.inspected_trait(named.def) else {
            return Value::Bool(false);
        };
        let meaning =
            if named.args.is_empty() {
                self.program.payload(&named)
            } else {
                RtType::union(info.heads.iter().filter_map(|head| {
                    head.receiver_for(self.program, &named.args, &info.variance)
                }))
            };
        Value::Bool(self.program.type_fits(&ty, &meaning))
    }
}

impl Program {
    /// Follow aliases, stopping at a trait. A trait's implementation types
    /// form a union for fitting but are not fields of the trait itself.
    fn inspected_base(&self, ty: &RtType) -> RtType {
        let mut ty = ty.clone();
        while let RtType::Named(named) = &ty
            && matches!(self.type_def(named.def).kind, TypeDefKind::Alias)
            && self.inspected_trait(named.def).is_none()
        {
            ty = self.payload(named);
        }
        ty
    }

    /// A concrete trait argument can only select types the impl allows.
    /// Keep a narrower bound, or the alternatives common to two unions.
    fn within_impl_bound(&self, arg: &RtType, bound: &RtType) -> Option<RtType> {
        if self.type_fits(arg, bound) {
            return Some(arg.clone());
        }
        if self.type_fits(bound, arg) {
            return Some(bound.clone());
        }
        fn parts(ty: &RtType) -> &[RtType] {
            match ty {
                RtType::Union(parts) => parts,
                _ => std::slice::from_ref(ty),
            }
        }
        let arg = self.inspected_base(arg);
        let bound = self.inspected_base(bound);
        let common = RtType::union(
            parts(&arg)
                .iter()
                .filter(|part| self.type_fits(part, &bound))
                .chain(
                    parts(&bound)
                        .iter()
                        .filter(|part| self.type_fits(part, &arg)),
                )
                .cloned(),
        );
        (!matches!(common, RtType::Never)).then_some(common)
    }
}

impl InspectedImpl {
    /// The runtime equivalent of the checker's `Head::kept`, for a fully
    /// known use of a trait. Bind an implementation's parameters from the
    /// trait arguments before testing those arguments in their variance.
    fn receiver_for(
        &self,
        program: &Program,
        args: &[RtType],
        variance: &[(bool, bool)],
    ) -> Option<RtType> {
        let mut bound = vec![None; self.bounds.len()];
        for (pattern, arg) in self.args.iter().zip(args) {
            bind(pattern, arg, &mut bound);
        }
        let mut types: Vec<_> = bound
            .into_iter()
            .zip(&self.bounds)
            .map(|(ty, default)| ty.unwrap_or_else(|| default.clone()))
            .collect();
        for (index, bound) in self.bounds.iter().enumerate() {
            if !matches!(bound, RtType::Any) {
                types[index] =
                    program.within_impl_bound(&types[index], &bound.substitute(&types))?;
            }
        }
        for ((pattern, arg), &(given, taken)) in self.args.iter().zip(args).zip(variance) {
            let mine = pattern.substitute(&types);
            let both = !given && !taken;
            if ((given || both) && !program.type_fits(&mine, arg))
                || ((taken || both) && !program.type_fits(arg, &mine))
            {
                return None;
            }
        }
        Some(self.receiver.substitute(&types))
    }
}

fn bind(pattern: &RtType, arg: &RtType, bound: &mut [Option<RtType>]) {
    match (pattern, arg) {
        (RtType::Param(index), _) => {
            bound[*index as usize].get_or_insert_with(|| arg.clone());
        }
        (RtType::List(mine), RtType::List(theirs)) => bind(mine, theirs, bound),
        (RtType::List(mine), RtType::Tuple(items)) => {
            bind(mine, &RtType::union(items.iter().cloned()), bound);
        }
        (RtType::Tuple(mine), RtType::Tuple(theirs)) if mine.len() == theirs.len() => {
            for (mine, theirs) in mine.iter().zip(theirs.iter()) {
                bind(mine, theirs, bound);
            }
        }
        (RtType::Named(mine), RtType::Named(theirs)) if mine.def == theirs.def => {
            for (mine, theirs) in mine.args.iter().zip(&theirs.args) {
                bind(mine, theirs, bound);
            }
        }
        _ => {}
    }
}
