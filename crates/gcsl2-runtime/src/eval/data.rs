//! A format-independent conversion from a complete data tree to the
//! runtime representation of the requested type.
use std::sync::Arc;

use super::{computed_fits, thrown, values_equal};
use crate::ir::Program;
use crate::types::{RtObject, RtType, TypeDefKind};
use crate::{EvalError, Float, Mark, Marked, Value};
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

pub(super) fn decode(
    program: &Program,
    value: &Value,
    ty: &RtType,
    allow_extra: bool,
) -> Result<Value, Mismatch> {
    // A reader already produced a complete tree. With the format-neutral
    // recursive Data type there are no constructors or projections, so
    // validate once with the iterative type tester and keep the tree.
    if let RtType::Named(named) = ty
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
        && matches!(item.as_ref(), RtType::Named(child) if child.def == named.def)
        && map.fields.is_empty()
        && matches!(map.rests.as_slice(), [(RtType::String, RtType::Named(child))] if child.def == named.def)
        && named.args.is_empty()
        && computed_fits(program, value.clone(), ty.clone())
    {
        return Ok(value.clone());
    }
    Decoder {
        program,
        allow_extra,
    }
    .convert(value, ty, "$", 0)
}

struct Decoder<'a> {
    program: &'a Program,
    allow_extra: bool,
}

impl Decoder<'_> {
    fn convert(
        &self,
        value: &Value,
        ty: &RtType,
        path: &str,
        depth: usize,
    ) -> Result<Value, Mismatch> {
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
            | (T::None, Value::None) => Ok(value.clone()),
            (T::Float, Value::Int(n)) => n
                .to_f64()
                .ok()
                .and_then(Float::new)
                .map(Value::Float)
                .ok_or_else(mismatch),
            (T::Literal(want), _)
                if std::mem::discriminant(want) == std::mem::discriminant(value)
                    && values_equal(want, value) =>
            {
                Ok(value.clone())
            }
            (T::Union(members), _) => {
                let mut best = None;
                for member in members.iter() {
                    match self.convert(value, member, path, depth + 1) {
                        Ok(value) => return Ok(value),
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
                }
                Err(best.unwrap_or_else(mismatch))
            }
            (T::Named(named), _) => {
                let def = self.program.type_def(named.def);
                let mark = match &def.kind {
                    TypeDefKind::Alias => None,
                    TypeDefKind::Distinct(mark) if !def.sealed => Some(mark),
                    _ => return Err(mismatch()),
                };
                let payload = self.convert(value, &self.program.payload(named), path, depth + 1)?;
                Ok(match mark {
                    None => payload,
                    Some(id) => Value::Marked(Arc::new(Marked::new(
                        Mark {
                            id: id.clone(),
                            shown: def.name.clone(),
                        },
                        payload,
                        None,
                    ))),
                })
            }
            (T::List(_) | T::Tuple(_), Value::List(items)) => {
                let items = items.finished().expect("a complete document");
                if matches!(ty,T::Tuple(types) if types.len() != items.len()) {
                    return Err(mismatch());
                }
                let mut made = Vec::with_capacity(items.len());
                for (i, item) in items.iter().enumerate() {
                    let target = match ty {
                        T::List(element) => element.as_ref(),
                        T::Tuple(types) => &types[i],
                        _ => unreachable!(),
                    };
                    made.push(self.convert(
                        item.computed().expect("complete item"),
                        target,
                        &format!("{path}[{i}]"),
                        depth + 1,
                    )?);
                }
                Ok(Value::list(made))
            }
            (T::Object(row), Value::Object(object)) => self.object(row, object, path, depth),
            _ => Err(mismatch()),
        }
    }

    fn object(
        &self,
        row: &RtObject,
        object: &crate::Object,
        path: &str,
        depth: usize,
    ) -> Result<Value, Mismatch> {
        let mut made = Vec::with_capacity(row.fields.len());
        let mut listed = vec![false; object.shape().fields().len()];
        for (key, written, ty) in &row.fields {
            let child = format!("{path}.{}", key.as_name().unwrap_or(written));
            let field = match object.shape().position(key) {
                Some(at) => {
                    listed[at] = true;
                    self.convert(
                        object.fields()[at].computed().expect("complete field"),
                        ty,
                        &child,
                        depth + 1,
                    )?
                }
                None if self.program.type_fits(&RtType::None, ty) => Value::None,
                None => {
                    return Err(Mismatch {
                        path: child,
                        expected: ty.to_string(),
                        found: "a missing field".into(),
                    });
                }
            };
            made.push((key.clone(), field));
        }
        for (at, field) in object.shape().fields().iter().enumerate() {
            if listed[at] {
                continue;
            }
            let child = format!("{path}.{}", field.key.as_name().unwrap_or(&field.written));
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
            made.push((field.key.clone(), self.convert(raw, ty, &child, depth + 1)?));
        }
        Ok(Value::object(made))
    }
}
