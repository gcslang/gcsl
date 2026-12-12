//! JSON primitives. Borrow the lexemes so integers keep all their digits,
//! objects stay in source order, and no user key can be mistaken for a
//! special marker used by the deserializer.
use std::fmt::{self, Write};

use serde::de::{Deserialize, Deserializer, MapAccess, Visitor};
use serde_json::value::RawValue;

use super::{Answer, Int, Value, flag, length, string};

/// Bound nesting independently of the input size and of serde's own
/// recursion limit. Only a single level is deserialized at a time.
const MAX_DEPTH: usize = 128;

struct Fields<'a>(Vec<(String, &'a RawValue)>);

impl<'de> Deserialize<'de> for Fields<'de> {
    fn deserialize<D: Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        struct Ordered;
        impl<'de> Visitor<'de> for Ordered {
            type Value = Fields<'de>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a JSON object")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut fields = Vec::new();
                while let Some(pair) = map.next_entry()? {
                    fields.push(pair);
                }
                Ok(Fields(fields))
            }
        }
        de.deserialize_map(Ordered)
    }
}

pub(super) fn read(args: &[Value]) -> Answer {
    let source = string(&args[0]);
    let result = serde_json::from_str::<&RawValue>(source)
        .map_err(|e| syntax(source, source, &e))
        .and_then(|raw| decode(source, raw.get(), 0));
    Ok(match result {
        Ok(value) => Value::list([value]),
        Err(error) => error,
    })
}

fn problem(line: usize, column: usize, reason: String) -> Value {
    Value::object([
        ("line", length(line)),
        ("column", length(column)),
        ("reason", Value::from(reason)),
    ])
}

fn location(source: &str, part: &str) -> (usize, usize) {
    // Every part borrows a slice of the same original input.
    let prefix = &source[..part.as_ptr() as usize - source.as_ptr() as usize];
    (
        prefix.bytes().filter(|&b| b == b'\n').count() + 1,
        prefix.rsplit('\n').next().unwrap_or_default().len() + 1,
    )
}

fn syntax(source: &str, part: &str, error: &serde_json::Error) -> Value {
    let (line, column) = location(source, part);
    let relative = error.line().max(1);
    let col = if relative == 1 { column - 1 } else { 0 } + error.column().max(1);
    let reason = error.to_string();
    let reason = reason
        .rsplit_once(" at line ")
        .map_or(&*reason, |(text, _)| text);
    problem(line + relative - 1, col, reason.to_owned())
}

fn decode(source: &str, part: &str, depth: usize) -> Result<Value, Value> {
    let invalid = |why: &str| {
        let (line, column) = location(source, part);
        problem(line, column, why.to_owned())
    };
    let error = |e| syntax(source, part, &e);
    if depth == MAX_DEPTH && matches!(part.as_bytes()[0], b'[' | b'{') {
        return Err(invalid("the document is nested too deeply"));
    }
    match part.as_bytes()[0] {
        b'n' => Ok(Value::None),
        b't' => Ok(Value::Bool(true)),
        b'f' => Ok(Value::Bool(false)),
        b'"' => serde_json::from_str::<String>(part)
            .map(Value::from)
            .map_err(error),
        b'[' => {
            let items: Vec<&RawValue> = serde_json::from_str(part).map_err(error)?;
            let items = items
                .into_iter()
                .map(|item| decode(source, item.get(), depth + 1))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(Value::list(items))
        }
        b'{' => {
            let Fields(fields) = serde_json::from_str(part).map_err(error)?;
            let fields = fields
                .into_iter()
                .map(|(name, item)| Ok((name, decode(source, item.get(), depth + 1)?)))
                .collect::<Result<Vec<_>, Value>>()?;
            Ok(Value::object(fields))
        }
        _ if part.contains(['.', 'e', 'E']) => {
            let number = part
                .parse::<f64>()
                .map_err(|_| invalid("expected a number"))?;
            Value::try_from(number).map_err(|_| invalid("the number is not a finite Float"))
        }
        _ => {
            let digits = part.strip_prefix('-').unwrap_or(part);
            if digits.len() as u64 > crate::MAX_INT_BITS
                || !digits.bytes().all(|b| b.is_ascii_digit())
                || digits.is_empty()
            {
                return Err(invalid("expected an integer within the Int size limit"));
            }
            let n =
                Int::from_digits(digits, 10).map_err(|_| invalid("the integer is too large"))?;
            Ok(Value::from(if part.starts_with('-') { n.neg() } else { n }))
        }
    }
}

pub(super) fn write(args: &[Value]) -> Answer {
    let mut writer = Writer {
        text: String::new(),
        path: "$".to_owned(),
        sort: flag(&args[2]),
        indent: None,
        remaining_indent: super::text::MAX_EXPANDED_BYTES,
    };
    if let Value::Int(width) = args[1].plain_ref() {
        let Some(width) = width.to_i64().and_then(|n| usize::try_from(n).ok()) else {
            return Ok(not_data("indent", "invalid indentation"));
        };
        writer.indent = Some(width);
    }
    Ok(match writer.value(&args[0], 0) {
        Ok(()) => Value::from(writer.text),
        Err(reason) => not_data(&writer.path, reason),
    })
}

fn not_data(path: &str, found: &str) -> Value {
    Value::object([("path", Value::from(path)), ("found", Value::from(found))])
}

struct Writer {
    text: String,
    path: String,
    sort: bool,
    indent: Option<usize>,
    // Bound the extra space an indentation argument alone can generate.
    remaining_indent: usize,
}

impl Writer {
    fn line(&mut self, depth: usize) -> Result<(), &'static str> {
        if let Some(width) = self.indent {
            let size = depth.checked_mul(width).ok_or("indentation too large")?;
            self.remaining_indent = self
                .remaining_indent
                .checked_sub(size)
                .ok_or("indentation too large")?;
            self.text
                .try_reserve(size.checked_add(1).ok_or("indentation too large")?)
                .map_err(|_| "indentation too large")?;
            self.text.push('\n');
            self.text.extend(std::iter::repeat_n(' ', size));
        }
        Ok(())
    }

    fn separator(&mut self, index: usize, depth: usize) -> Result<(), &'static str> {
        if index != 0 {
            self.text.push(',');
        }
        self.line(depth + 1)
    }

    fn value(&mut self, value: &Value, depth: usize) -> Result<(), &'static str> {
        if depth == MAX_DEPTH && matches!(value.plain_ref(), Value::List(_) | Value::Object(_)) {
            return Err("too many nested values");
        }
        match value.plain_ref() {
            Value::None => self.text.push_str("null"),
            Value::Bool(b) => self.text.push_str(if *b { "true" } else { "false" }),
            Value::Int(n) => write!(self.text, "{n}").expect("write to String"),
            Value::Float(n) => write!(self.text, "{n}").expect("write to String"),
            Value::String(s) => self.text.push_str(&quoted(s)),
            Value::Bytes(_) => {
                let encoded = super::bytes::base64(&[value.clone(), Value::Bool(false)])
                    .expect("encoding bytes always works");
                self.text.push('"');
                self.text.push_str(string(&encoded));
                self.text.push('"');
            }
            Value::List(items) => {
                self.text.push('[');
                let items = items.finished().expect("jsonWrite needs the whole list");
                for (i, item) in items.iter().enumerate() {
                    self.separator(i, depth)?;
                    let before = self.path.len();
                    write!(self.path, "[{i}]").expect("write to String");
                    self.value(item.computed().expect("a complete item"), depth + 1)?;
                    self.path.truncate(before);
                }
                if !items.is_empty() {
                    self.line(depth)?;
                }
                self.text.push(']');
            }
            Value::Object(obj) => {
                self.text.push('{');
                let mut fields = obj
                    .shape()
                    .fields()
                    .iter()
                    .zip(obj.fields())
                    .map(|(field, slot)| Ok((field.key.as_name().ok_or("a non-string key")?, slot)))
                    .collect::<Result<Vec<_>, &'static str>>()?;
                if self.sort {
                    fields.sort_unstable_by_key(|(name, _)| *name);
                }
                for (i, (name, item)) in fields.iter().enumerate() {
                    self.separator(i, depth)?;
                    let key = quoted(name);
                    self.text.push_str(&key);
                    self.text.push(':');
                    if self.indent.is_some() {
                        self.text.push(' ');
                    }
                    let before = self.path.len();
                    if name.starts_with(|c: char| c == '_' || c.is_alphabetic())
                        && name.chars().all(|c| c == '_' || c.is_alphanumeric())
                    {
                        self.path.push('.');
                        self.path.push_str(name);
                    } else {
                        write!(self.path, "[{key}]").expect("write to String");
                    }
                    self.value(item.computed().expect("a complete field"), depth + 1)?;
                    self.path.truncate(before);
                }
                if !fields.is_empty() {
                    self.line(depth)?;
                }
                self.text.push('}');
            }
            Value::Range(_) | Value::SteppedRange(_) => return Err("a range"),
            Value::Function(_) => return Err("a callable"),
            Value::Type(_) => return Err("a type"),
            Value::Extern(_) => return Err("a host value"),
            Value::Marked(_) => unreachable!("plain_ref removes marks"),
        }
        Ok(())
    }
}

fn quoted(text: &str) -> String {
    serde_json::to_string(text).expect("JSON can represent a string")
}
