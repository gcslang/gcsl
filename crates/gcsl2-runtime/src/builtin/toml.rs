//! TOML documents. Use the parser's spanned tree directly to keep source
//! positions, field order and the distinction between a date and a table.
use std::fmt::Write;
use std::sync::Arc;

use ::toml::de::{DeTable, DeValue};
use ::toml::{Spanned, Value as Toml};

use super::{Answer, Value, length, string};
use crate::ir::Program;
use crate::types::{RtType, TypeDefKind};
use crate::{Mark, Marked};

const MAX_DEPTH: usize = 128;

/// Only an ordinary, unsealed distinct type with this exact payload can
/// represent an offset timestamp. A caller declaring the primitive under
/// another signature cannot use it to manufacture an unrelated mark.
fn instant_mark(program: &Program, witness: &Value) -> Option<Mark> {
    let Value::Type(ty) = witness.plain_ref() else {
        return None;
    };
    let RtType::Named(named) = ty.as_ref() else {
        return None;
    };
    let def = program.type_def(named.def);
    let (TypeDefKind::Distinct(id), RtType::Object(row)) = (&def.kind, &def.target) else {
        return None;
    };
    if def.sealed
        || !named.args.is_empty()
        || program.data_constructor(named.def).is_some()
        || !row.rests.is_empty()
        || !matches!(row.fields.as_slice(), [(key, _, RtType::Int)] if key.as_name() == Some("nanoseconds"))
    {
        return None;
    }
    Some(Mark {
        id: id.clone(),
        shown: def.name.clone(),
    })
}

pub(crate) fn read(program: &Program, text: &Value, instant: &Value) -> Value {
    let source = string(text);
    let result = DeTable::parse(source)
        .map_err(|e| syntax(source, e.span().map_or(0, |span| span.start), e.message()))
        .and_then(|table| {
            let mark = instant_mark(program, instant);
            read_table(table.get_ref(), mark.as_ref(), 0)
                .map_err(|(at, reason)| syntax(source, at, reason))
        });
    match result {
        Ok(value) => Value::list([value]),
        Err(error) => error,
    }
}

fn syntax(source: &str, at: usize, reason: &str) -> Value {
    let prefix = &source.as_bytes()[..at.min(source.len())];
    let line = prefix.iter().filter(|&&b| b == b'\n').count() + 1;
    let column = prefix.len()
        - prefix
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(0, |i| i + 1)
        + 1;
    Value::object([
        ("line", length(line)),
        ("column", length(column)),
        ("reason", Value::from(reason)),
    ])
}

type Invalid = (usize, &'static str);

fn read_table(table: &DeTable<'_>, instant: Option<&Mark>, depth: usize) -> Result<Value, Invalid> {
    let mut fields = Vec::with_capacity(table.len());
    for (key, value) in table {
        fields.push((
            key.get_ref().as_ref(),
            read_value(value, instant, depth + 1)?,
        ));
    }
    Ok(Value::object(fields))
}

fn read_value(
    value: &Spanned<DeValue<'_>>,
    instant: Option<&Mark>,
    depth: usize,
) -> Result<Value, Invalid> {
    let error = |reason| (value.span().start, reason);
    if depth > MAX_DEPTH {
        return Err(error("the document is nested too deeply"));
    }
    match value.get_ref() {
        DeValue::String(text) => Ok(Value::from(text.as_ref())),
        DeValue::Boolean(b) => Ok(Value::Bool(*b)),
        DeValue::Integer(n) => i64::from_str_radix(n.as_str(), n.radix())
            .map(Value::from)
            .map_err(|_| error("expected a signed 64-bit integer")),
        DeValue::Float(n) => n
            .as_str()
            .parse::<f64>()
            .ok()
            .and_then(crate::Float::new)
            .map(Value::Float)
            .ok_or_else(|| error("expected a finite float")),
        DeValue::Datetime(date) if date.offset.is_some() => {
            let mark = instant.ok_or_else(|| error("expected an Instant type"))?;
            let nanos = super::time::instant::parse(&date.to_string())
                .ok_or_else(|| error("expected a valid offset timestamp"))?;
            let payload = Value::object([("nanoseconds", Value::Int(nanos))]);
            Ok(Value::Marked(Arc::new(Marked::new(
                mark.clone(),
                payload,
                None,
            ))))
        }
        DeValue::Datetime(date) => Ok(Value::from(date.to_string())),
        DeValue::Table(table) => read_table(table, instant, depth),
        DeValue::Array(items) => {
            let mut values = Vec::with_capacity(items.len());
            for item in items.iter() {
                values.push(read_value(item, instant, depth + 1)?);
            }
            Ok(Value::list(values))
        }
    }
}

pub(super) fn write(args: &[Value]) -> Answer {
    let value = &args[0];
    let mut path = "$".to_owned();
    let result = if matches!(value.plain_ref(), Value::Object(_)) {
        encode(value, &mut path, 0)
            .and_then(|value| ::toml::to_string(&value).map_err(|_| "an invalid TOML document"))
    } else {
        Err("expected an object at the top level")
    };
    Ok(match result {
        Ok(text) => Value::from(text),
        Err(found) => Value::object([("path", Value::from(path)), ("found", Value::from(found))]),
    })
}

fn encode(value: &Value, path: &mut String, depth: usize) -> Result<Toml, &'static str> {
    if depth > MAX_DEPTH {
        return Err("too many nested values");
    }
    match value.plain_ref() {
        Value::None => Err("none"),
        Value::Bool(b) => Ok(Toml::Boolean(*b)),
        Value::Int(n) => n
            .to_i64()
            .map(Toml::Integer)
            .ok_or("an integer outside the signed 64-bit range"),
        Value::Float(n) => Ok(Toml::Float(n.get())),
        Value::String(s) => Ok(Toml::String(s.to_string())),
        Value::Bytes(_) => {
            let encoded = super::bytes::base64(&[value.clone(), Value::Bool(false)])
                .expect("encoding bytes always works");
            Ok(Toml::String(string(&encoded).to_owned()))
        }
        Value::List(items) => {
            let items = items.finished().expect("tomlWrite needs the whole list");
            let mut values = Vec::with_capacity(items.len());
            for (index, item) in items.iter().enumerate() {
                let before = path.len();
                write!(path, "[{index}]").expect("writing to a String");
                values.push(encode(
                    item.computed().expect("complete item"),
                    path,
                    depth + 1,
                )?);
                path.truncate(before);
            }
            Ok(Toml::Array(values))
        }
        Value::Object(object) => {
            let mut table = ::toml::Table::new();
            for (field, item) in object.shape().fields().iter().zip(object.fields()) {
                let name = field.key.as_name().ok_or("a non-string key")?;
                let before = path.len();
                path.push('.');
                path.push_str(name);
                table.insert(
                    name.to_owned(),
                    encode(item.computed().expect("complete field"), path, depth + 1)?,
                );
                path.truncate(before);
            }
            Ok(Toml::Table(table))
        }
        Value::Range(_) | Value::SteppedRange(_) => Err("a range"),
        Value::Function(_) => Err("a callable"),
        Value::Type(_) => Err("a type"),
        Value::Extern(_) => Err("a host value"),
        Value::Marked(_) => unreachable!("plain_ref removes marks"),
    }
}
