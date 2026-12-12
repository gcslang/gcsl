//! The keys of objects' fields.
//!
//! A key is any value that can be compared: a name, which is a string, or
//! an integer, a boolean, `none`, a float, a value of an `extern type`,
//! which is compared by its type and identity, or a list, an object or a
//! marked value made of such values. A callable, a range and a type are
//! never keys, which the checker guarantees. `1` and `"1"` are different
//! keys, and `1` and `1.0` are the same, as they are equal.
//!
//! A key is computed in full when the object it is in is made. Two keys
//! are compared by a canonical encoding of their values: an object's
//! fields are encoded in an order of their own, so objects with the same
//! fields in different orders encode the same. The encoding is made on an
//! explicit stack, so keys nested however deeply can be compared.

use std::fmt::Write as _;
use std::sync::Arc;

use crate::host::ExternValue;
use crate::ir::TypeTest;
use crate::value::{Mark, MarkId, Value};

/// The key of an object's field.
#[derive(Clone, Debug)]
pub enum Key {
    /// A string, as every name is.
    Name(Arc<str>),
    /// A value of an `extern type`, which is the same key as another of
    /// its type with the same identity.
    Extern(ExternValue),
    /// Any other value, computed in full, with its canonical encoding.
    Value {
        /// The value.
        value: Value,
        /// Its encoding, which equal values share.
        encoded: Arc<[u8]>,
    },
}

impl Key {
    /// The key a value computed in full stands for.
    pub fn from_value(value: Value) -> Key {
        match value.plain_ref() {
            Value::String(text) if !matches!(value, Value::Marked(_)) => Key::Name(text.clone()),
            Value::Extern(host) if !matches!(value, Value::Marked(_)) => Key::Extern(host.clone()),
            _ => {
                let encoded = encode(&value).into();
                Key::Value { value, encoded }
            }
        }
    }

    /// The value the key is.
    pub fn to_value(&self) -> Value {
        match self {
            Key::Name(name) => Value::String(name.clone()),
            Key::Extern(host) => Value::Extern(host.clone()),
            Key::Value { value, .. } => value.clone(),
        }
    }

    /// The name the key is, if it is a string.
    pub fn as_name(&self) -> Option<&str> {
        match self {
            Key::Name(name) => Some(name),
            Key::Extern(_) | Key::Value { .. } => None,
        }
    }

    /// Whether the key is the name `name`.
    pub fn is(&self, name: &str) -> bool {
        self.as_name() == Some(name)
    }

    /// Whether the key is the same as `other`: whether their values are
    /// equal.
    pub fn same(&self, other: &Key) -> bool {
        match (self, other) {
            (Key::Name(a), Key::Name(b)) => a == b,
            (Key::Extern(a), Key::Extern(b)) => a.same(b),
            (Key::Value { encoded: a, .. }, Key::Value { encoded: b, .. }) => a == b,
            _ => false,
        }
    }

    /// The hash of a name looked up without allocating a key.
    pub(crate) fn hash_name(name: &str) -> u64 {
        use std::hash::{Hash as _, Hasher as _};
        let mut hasher = std::hash::DefaultHasher::new();
        0u8.hash(&mut hasher);
        name.hash(&mut hasher);
        hasher.finish()
    }

    /// A hash of the key that agrees with [`same`](Self::same): keys that
    /// are the same hash alike.
    pub fn hash_value(&self) -> u64 {
        use std::hash::{Hash as _, Hasher as _};
        let mut hasher = std::hash::DefaultHasher::new();
        match self {
            Key::Name(name) => return Self::hash_name(name),
            Key::Extern(host) => {
                1u8.hash(&mut hasher);
                host.mark().id.hash(&mut hasher);
                host.identity().as_bytes().hash(&mut hasher);
            }
            Key::Value { encoded, .. } => {
                2u8.hash(&mut hasher);
                encoded.hash(&mut hasher);
            }
        }
        hasher.finish()
    }

    /// How the key is written before `=` in an object's debug form: a name
    /// as a name, in backticks if it must be, and any other key in
    /// brackets, as in `[80]`.
    pub fn written(&self) -> Arc<str> {
        match self {
            Key::Name(name) => written_name(name),
            Key::Extern(host) => format!("[{}]", host.data().debug()).into(),
            Key::Value { value, .. } => format!("[{value}]").into(),
        }
    }
}

impl From<&str> for Key {
    fn from(name: &str) -> Self {
        Key::Name(name.into())
    }
}

impl From<String> for Key {
    fn from(name: String) -> Self {
        Key::Name(name.into())
    }
}

impl From<Arc<str>> for Key {
    fn from(name: Arc<str>) -> Self {
        Key::Name(name)
    }
}

/// The words a name cannot be without backticks, as the lexer reads them.
/// They must be the lexer's keywords.
pub const KEYWORDS: [&str; 22] = [
    "true", "false", "and", "or", "not", "let", "mut", "if", "else", "for", "in", "while", "match",
    "break", "continue", "is", "none", "fn", "return", "this", "typeof", "abort",
];

/// `name` as a key is written: plainly if it reads as one name, in
/// backticks if it can be, and otherwise as a string in brackets.
pub fn written_name(name: &str) -> Arc<str> {
    let mut chars = name.chars();
    let plain = chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '+'))
        && !KEYWORDS.contains(&name);
    if plain {
        return name.into();
    }
    if !name.is_empty() && !name.contains(['`', '\n', '\r']) {
        return format!("`{name}`").into();
    }
    format!("[{}]", Value::String(name.into())).into()
}

/// Which keys a read through a key computed while the program runs can
/// find: those the object's type lists, and those its types for other
/// fields take. An object can have more fields than its type lists, as a
/// value narrowed from `Any` can, and those are not found.
#[derive(Clone, Debug, Default)]
pub struct KeyFilter {
    /// The keys listed.
    pub keys: Vec<Key>,
    /// For each type for other fields, the tests a key passes to be one of
    /// its keys: it is if it passes any. `None` takes every key.
    pub tests: Vec<Option<Vec<TypeTest>>>,
}

/// Whether `value`, computed in full, can be a key: whether it holds no
/// range, callable or type anywhere, which `==` compares as no key can be
/// (two ranges are never equal, a callable is equal to itself, and a type
/// to the same type). A marked value is looked inside, its payload, not
/// what its type's `equalBy()` gives. A value that cannot be a key is
/// never equal to one that can, which `==` makes sure of: a range,
/// callable or type is equal only to another of its own kind.
pub(crate) fn can_be_key(value: &Value) -> bool {
    let mut work = vec![value.clone()];
    while let Some(value) = work.pop() {
        match value {
            Value::Range(_) | Value::SteppedRange(_) | Value::Function(_) | Value::Type(_) => {
                return false;
            }
            Value::List(list) => {
                let items = list.finished().unwrap_or(list.known());
                work.extend(items.iter().map(|item| item.value().unwrap_or(Value::None)));
            }
            Value::Object(object) => {
                work.extend(
                    object
                        .fields()
                        .iter()
                        .map(|field| field.value().unwrap_or(Value::None)),
                );
            }
            Value::Marked(marked) => work.push(marked.value.clone()),
            Value::Int(_)
            | Value::Float(_)
            | Value::Bool(_)
            | Value::None
            | Value::String(_)
            | Value::Bytes(_)
            | Value::Extern(_) => {}
        }
    }
    true
}

/// The canonical encoding of `value`, computed in full: equal values, and
/// only those, encode the same.
fn encode(value: &Value) -> Vec<u8> {
    /// What is left to encode, last first.
    enum Work {
        Value(Value),
        Key(Key),
        /// Joins the encodings of a list's items, the last `usize` made.
        List(usize),
        /// Joins the encodings of an object's keys and values, the last
        /// `usize` pairs made, in order of their keys' encodings.
        Object(usize),
        /// Puts a mark before the encoding made last.
        Mark(Mark),
    }
    let mut work = vec![Work::Value(value.clone())];
    let mut made: Vec<Vec<u8>> = Vec::new();
    while let Some(item) = work.pop() {
        match item {
            Work::Value(value) => match value {
                Value::Int(value) => made.push(tagged(b'i', value.to_string().as_bytes())),
                Value::Float(value) => {
                    // A float that is an integer is that integer's key.
                    let float = value.get();
                    if float.fract() == 0.0 {
                        let int = crate::int::Int::from_integral_f64(float);
                        made.push(tagged(b'i', int.to_string().as_bytes()));
                    } else {
                        made.push(tagged(b'f', &float.to_bits().to_le_bytes()));
                    }
                }
                Value::Bool(value) => made.push(tagged(b'b', &[u8::from(value)])),
                Value::None => made.push(tagged(b'n', &[])),
                Value::String(text) => made.push(tagged(b's', text.as_bytes())),
                Value::Bytes(bytes) => made.push(tagged(b'y', &bytes)),
                Value::List(list) => {
                    // A key is computed in full, every rest with it.
                    let items = list.finished().unwrap_or(list.known());
                    work.push(Work::List(items.len()));
                    for item in items.iter().rev() {
                        work.push(Work::Value(item.value().unwrap_or(Value::None)));
                    }
                }
                Value::Object(object) => {
                    work.push(Work::Object(object.fields().len()));
                    for (name, field) in object.shape().fields().iter().zip(object.fields()).rev() {
                        work.push(Work::Value(field.value().unwrap_or(Value::None)));
                        work.push(Work::Key(name.key.clone()));
                    }
                }
                // A value of a type that says what it is compared by, once
                // a key has held it, by what its `equalBy()` gave.
                Value::Marked(marked) => {
                    work.push(Work::Mark(marked.mark.clone()));
                    let compared = marked.projection.get().unwrap_or(&marked.value);
                    work.push(Work::Value(compared.clone()));
                }
                // By its type and identity, as a key of its own is.
                Value::Extern(host) => {
                    made.push(tagged(
                        b'x',
                        &[
                            tagged(b'k', mark_id(host.mark()).as_bytes()),
                            tagged(b'i', host.identity().as_bytes()),
                        ]
                        .concat(),
                    ));
                }
                // The checker guarantees these are never keys.
                Value::Range(_) | Value::SteppedRange(_) | Value::Function(_) | Value::Type(_) => {
                    made.push(tagged(b'?', &[]));
                }
            },
            Work::Key(Key::Name(name)) => made.push(tagged(b's', name.as_bytes())),
            Work::Key(Key::Extern(host)) => work.push(Work::Value(Value::Extern(host))),
            Work::Key(Key::Value { encoded, .. }) => made.push(encoded.to_vec()),
            Work::List(len) => {
                let items = made.split_off(made.len() - len);
                made.push(tagged(b'l', &items.concat()));
            }
            Work::Object(len) => {
                let parts = made.split_off(made.len() - 2 * len);
                let mut pairs: Vec<Vec<u8>> = parts
                    .chunks(2)
                    .map(|pair| [pair[0].as_slice(), pair[1].as_slice()].concat())
                    .collect();
                pairs.sort();
                made.push(tagged(b'o', &pairs.concat()));
            }
            Work::Mark(mark) => {
                let inner = made.pop().expect("the marked value was encoded");
                let id = mark_id(&mark);
                made.push(tagged(b'm', &[tagged(b'k', id.as_bytes()), inner].concat()));
            }
        }
    }
    made.pop().expect("the value was encoded")
}

/// The text that stands for the type a mark is of, in an encoding.
fn mark_id(mark: &Mark) -> String {
    let mut id = String::new();
    match &mark.id {
        MarkId::Distinct(number) => {
            let _ = write!(id, "d{number}");
        }
        MarkId::Member { family, name } => {
            let _ = write!(id, "m{family}:{name}");
        }
    }
    id
}

/// `bytes`, with `tag` and their length before them, so that no encoding
/// is the start of another.
fn tagged(tag: u8, bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len() + 9);
    out.push(tag);
    out.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
    out.extend_from_slice(bytes);
    out
}
