//! A format-independent conversion from a complete data tree to the
//! runtime representation of the requested type.
use std::sync::Arc;

use super::{Lazy, Machine, Task, call_inputs, computed_fits, thrown, values_equal};
use crate::ir::{GlobalId, Program};
use crate::types::{DataConstructor, RtObject, RtType, TypeDefKind};
use crate::{EvalError, Float, Key, Mark, Marked, Value};
use gcsl2_diagnostics::Span;

pub(super) struct Mismatch {
    path: String,
    expected: String,
    found: String,
}

impl Mismatch {
    pub(super) fn error(self, program: &Program, span: Span) -> EvalError {
        let Some(family) = program.error_family() else {
            return EvalError::new(
                crate::ErrorKind::Aborted(Some("data type mismatch".into())),
                span,
            );
        };
        thrown(
            crate::error::error_member(
                family,
                "Mismatch",
                vec![
                    ("path", Value::from(self.path)),
                    ("expected", Value::from(self.expected)),
                    ("found", Value::from(self.found)),
                ],
            ),
            span,
        )
    }
}

// Check the whole structure before starting any calls. In particular,
// testing a losing member of a union must never run its constructors.
enum Action {
    Push(Value),
    Mark(Mark),
    List(usize),
    Object(Vec<Key>),
    Construct {
        function: GlobalId,
        path: String,
        expected: String,
    },
}

pub(super) struct Plan {
    span: Span,
    actions: std::vec::IntoIter<Action>,
}

impl Plan {
    /// A failed call keeps its original error as the cause. A successful
    /// call leaves its result on the machine's ordinary value stack.
    pub(super) fn failure(&self, program: &Program, error: EvalError) -> EvalError {
        let Some(Action::Construct { path, expected, .. }) = self.actions.as_slice().first() else {
            unreachable!("suspended at a constructor")
        };
        let Some(thrown) = error.error.as_ref() else {
            return error;
        };
        let mut mismatch = Mismatch {
            path: path.clone(),
            expected: expected.clone(),
            found: format!("constructor threw {thrown}"),
        }
        .error(program, self.span);
        mismatch.cause = Some(Arc::new(error));
        mismatch
    }
}

impl Machine<'_> {
    pub(super) fn decode_data(&mut self, span: Span) -> Result<(), EvalError> {
        let allow_extra = super::boolean(self.pop());
        let Value::Type(ty) = self.pop().plain() else {
            unreachable!("the target is a type")
        };
        let value = self.pop();
        let actions = decode(self.program, &value, &ty, allow_extra)
            .map_err(|error| error.error(self.program, span))?;
        self.build_data(Plan {
            span,
            actions: actions.into_iter(),
        });
        Ok(())
    }

    pub(super) fn construct_data(&mut self, span: Span) -> Result<(), EvalError> {
        let Value::Function(function) = self.pop().plain() else {
            unreachable!("a constructor global holds a function")
        };
        // A function at the top of a directory can also have its own
        // synthetic receiver. Let it take the usual default.
        let input = Lazy::done(self.pop());
        let inputs = call_inputs(self.program, &function, std::iter::once(Some(input)));
        self.start_call(&function, inputs, span)
    }

    pub(super) fn resume_data(&mut self, mut plan: Plan) {
        let _completed = plan.actions.next();
        self.build_data(plan);
    }

    fn build_data(&mut self, mut plan: Plan) {
        while let Some(action) = plan.actions.as_slice().first() {
            if let Action::Construct { function, .. } = action {
                let function = self.graph.global(*function);
                let span = plan.span;
                self.tasks.push(Task::ResumeData(Box::new(plan)));
                self.tasks.push(Task::ConstructData(span));
                self.force(&function);
                return;
            }
            let value = match plan.actions.next().expect("looked at above") {
                Action::Push(value) => value,
                Action::Mark(mark) => Value::Marked(Arc::new(Marked::new(mark, self.pop(), None))),
                Action::List(count) => Value::list(self.values.drain(self.values.len() - count..)),
                Action::Object(keys) => {
                    let values = self.values.drain(self.values.len() - keys.len()..);
                    Value::object(keys.into_iter().zip(values))
                }
                Action::Construct { .. } => unreachable!("handled above"),
            };
            self.values.push(value);
        }
    }
}

fn decode(
    program: &Program,
    value: &Value,
    ty: &RtType,
    allow_extra: bool,
) -> Result<Vec<Action>, Mismatch> {
    // A reader already produced a complete tree. With the format-neutral
    // recursive Data type there are no constructors or projections, so
    // validate once with the iterative type tester and keep the tree.
    if plain_data(program, ty) && computed_fits(program, value.clone(), ty.clone()) {
        return Ok(vec![Action::Push(value.clone())]);
    }
    let mut decoder = Decoder {
        program,
        allow_extra,
        actions: Vec::new(),
        active: Vec::new(),
    };
    decoder.convert(value, ty, "$", 0)?;
    Ok(decoder.actions)
}

fn plain_data(program: &Program, ty: &RtType) -> bool {
    if let RtType::Named(named) = ty
        && program.data_constructor(named.def).is_none()
        && matches!(program.type_def(named.def).kind, TypeDefKind::Alias)
        && let RtType::Union(members) = &program.type_def(named.def).target
        && let [
            RtType::None,
            RtType::Bool,
            RtType::Int,
            RtType::Float,
            RtType::String,
            RtType::List(item),
            RtType::Object(map),
        ] = members.as_ref()
    {
        named.args.is_empty()
            && matches!(item.as_ref(), RtType::Named(child) if child.def == named.def)
            && map.fields.is_empty()
            && matches!(map.rests.as_slice(), [(RtType::String, RtType::Named(child))] if child.def == named.def)
    } else {
        false
    }
}

struct Decoder<'p, 'v> {
    program: &'p Program,
    allow_extra: bool,
    actions: Vec<Action>,
    active: Vec<(&'v Value, RtType)>,
}

fn child_path(path: &str, key: &Key, written: &str) -> String {
    let name = key.as_name().unwrap_or(written);
    let mut child = String::with_capacity(path.len() + name.len() + 1);
    child.push_str(path);
    crate::builtin::document::field_path(&mut child, name, None);
    child
}

impl<'v> Decoder<'_, 'v> {
    fn convert(
        &mut self,
        value: &'v Value,
        ty: &RtType,
        path: &str,
        depth: usize,
    ) -> Result<(), Mismatch> {
        use RtType as T;
        let mismatch = || Mismatch {
            path: path.to_owned(),
            expected: ty.to_string(),
            found: match value.plain_ref() {
                Value::Bool(_) => "Bool",
                Value::None => "none",
                Value::Float(_) => "Float",
                Value::Int(_) => "Int",
                Value::String(_) => "String",
                Value::List(_) => "a list",
                Value::Object(_) => "an object",
                _ => "a non-data value",
            }
            .to_owned(),
        };
        // Guard non-productive recursive aliases as well as nested data.
        if depth > 192 {
            return Err(Mismatch {
                found: "too many nested types".into(),
                ..mismatch()
            });
        }
        match (ty, value) {
            (T::Any, _)
            | (T::Bool, Value::Bool(_))
            | (T::Int, Value::Int(_))
            | (T::Float, Value::Float(_))
            | (T::String, Value::String(_))
            | (T::None, Value::None) => {
                self.actions.push(Action::Push(value.clone()));
                Ok(())
            }
            (T::Float, Value::Int(n)) => n
                .to_f64()
                .ok()
                .and_then(Float::new)
                .map(Value::Float)
                .map(|v| self.actions.push(Action::Push(v)))
                .ok_or_else(mismatch),
            (T::Literal(want), _)
                if std::mem::discriminant(want) == std::mem::discriminant(value)
                    && values_equal(want, value) =>
            {
                self.actions.push(Action::Push(value.clone()));
                Ok(())
            }
            (T::Union(members), _) => {
                let mut best = None;
                let start = self.actions.len();
                for member in members.iter() {
                    match self.convert(value, member, path, depth + 1) {
                        Ok(()) => return Ok(()),
                        Err(error)
                            if error.path.len()
                                > best
                                    .as_ref()
                                    .map_or(path.len(), |e: &Mismatch| e.path.len()) =>
                        {
                            best = Some(error)
                        }
                        Err(_) => {}
                    }
                    self.actions.truncate(start);
                }
                Err(best.unwrap_or_else(mismatch))
            }
            (T::Named(named), _) => {
                // A TOML timestamp with an offset already carries the
                // Instant mark. Retain it for Instant and for a nested
                // Data field. A generic mark alone cannot prove its args.
                if let Value::Marked(marked) = value
                    && named.args.is_empty()
                    && self.program.data_constructor(named.def).is_none()
                {
                    let def = self.program.type_def(named.def);
                    if (!def.sealed
                        && matches!(&def.kind, TypeDefKind::Distinct(id) if marked.mark().id() == id))
                        || plain_data(self.program, ty)
                            && computed_fits(self.program, value.clone(), ty.clone())
                    {
                        self.actions.push(Action::Push(value.clone()));
                        return Ok(());
                    }
                }
                // A constructor can itself accept a union containing its
                // result. Trying N as the input of N(x: N | Int) again
                // has made no progress. A nested field, or a different
                // instantiation like the inner Box of Box<Box<Int>>, has.
                if self
                    .active
                    .iter()
                    .rev()
                    .take_while(|(parent, _)| std::ptr::eq(*parent, value))
                    .any(|(_, active)| active.same(ty))
                {
                    return Err(mismatch());
                }
                let (input, finish) =
                    if let Some(constructor) = self.program.data_constructor(named.def) {
                        let DataConstructor::Checked { function, input } = constructor else {
                            return Err(Mismatch {
                                found: "no usable document constructor".into(),
                                ..mismatch()
                            });
                        };
                        (
                            input.substitute(&named.args),
                            Some(Action::Construct {
                                function: *function,
                                path: path.to_owned(),
                                expected: ty.to_string(),
                            }),
                        )
                    } else {
                        let def = self.program.type_def(named.def);
                        let mark = match &def.kind {
                            TypeDefKind::Alias => None,
                            TypeDefKind::Distinct(id) if !def.sealed => Some(Action::Mark(Mark {
                                id: id.clone(),
                                shown: def.name.clone(),
                            })),
                            _ => return Err(mismatch()),
                        };
                        (self.program.payload(named), mark)
                    };
                self.active.push((value, ty.clone()));
                let converted = self.convert(value, &input, path, depth + 1);
                self.active.pop();
                converted?;
                self.actions.extend(finish);
                Ok(())
            }
            (T::List(_) | T::Tuple(_), Value::List(items)) => {
                let items = items.finished().expect("a complete document");
                if matches!(ty,T::Tuple(types) if types.len() != items.len()) {
                    return Err(mismatch());
                }
                for (i, item) in items.iter().enumerate() {
                    let target = match ty {
                        T::List(element) => element.as_ref(),
                        T::Tuple(types) => &types[i],
                        _ => unreachable!(),
                    };
                    self.convert(
                        item.computed().expect("complete item"),
                        target,
                        &format!("{path}[{i}]"),
                        depth + 1,
                    )?;
                }
                self.actions.push(Action::List(items.len()));
                Ok(())
            }
            (T::Object(row), Value::Object(object)) => self.object(row, object, path, depth),
            _ => Err(mismatch()),
        }
    }

    fn object(
        &mut self,
        row: &RtObject,
        object: &'v crate::Object,
        path: &str,
        depth: usize,
    ) -> Result<(), Mismatch> {
        let mut made = Vec::with_capacity(row.fields.len());
        let mut listed = vec![false; object.shape().fields().len()];
        for (key, written, ty) in &row.fields {
            let child = child_path(path, key, written);
            match object.shape().position(key) {
                Some(at) => {
                    listed[at] = true;
                    self.convert(
                        object.fields()[at].computed().expect("complete field"),
                        ty,
                        &child,
                        depth + 1,
                    )?
                }
                None if self.program.type_fits(&RtType::None, ty) => {
                    self.actions.push(Action::Push(Value::None))
                }
                None => {
                    return Err(Mismatch {
                        path: child,
                        expected: ty.to_string(),
                        found: "a missing field".into(),
                    });
                }
            };
            made.push(key.clone());
        }
        for (at, field) in object.shape().fields().iter().enumerate() {
            if listed[at] {
                continue;
            }
            let child = child_path(path, &field.key, &field.written);
            let Some((_, ty)) = row.rests.iter().find(|(constraint, _)| {
                computed_fits(self.program, field.key.to_value(), constraint.clone())
            }) else {
                if self.allow_extra {
                    continue;
                }
                return Err(Mismatch {
                    path: child,
                    expected: "no extra fields".into(),
                    found: "an extra field".into(),
                });
            };
            let raw = object.fields()[at].computed().expect("complete field");
            self.convert(raw, ty, &child, depth + 1)?;
            made.push(field.key.clone());
        }
        self.actions.push(Action::Object(made));
        Ok(())
    }
}
