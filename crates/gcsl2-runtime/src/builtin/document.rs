//! Shared diagnostic positions and paths for text documents.
use super::{Value, length};

pub(super) fn problem(line: usize, column: usize, reason: &str) -> Value {
    Value::object([
        ("line", length(line)),
        ("column", length(column)),
        ("reason", Value::from(reason)),
    ])
}

pub(super) fn location(source: &str, at: usize) -> (usize, usize) {
    let prefix = &source.as_bytes()[..at.min(source.len())];
    (
        prefix.iter().filter(|&&b| b == b'\n').count() + 1,
        prefix
            .rsplit(|&b| b == b'\n')
            .next()
            .unwrap_or_default()
            .len()
            + 1,
    )
}

pub(super) fn not_data(path: &str, found: &str) -> Value {
    Value::object([("path", Value::from(path)), ("found", Value::from(found))])
}

pub(crate) fn field_path(path: &mut String, name: &str, quoted: Option<&str>) {
    if name.starts_with(|c: char| c == '_' || c.is_alphabetic())
        && name.chars().all(|c| c == '_' || c.is_alphanumeric())
    {
        path.push('.');
        path.push_str(name);
    } else {
        path.push('[');
        if let Some(key) = quoted {
            path.push_str(key);
        } else {
            path.push_str(&serde_json::to_string(name).expect("JSON can represent a string"));
        }
        path.push(']');
    }
}
