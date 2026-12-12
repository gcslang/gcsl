use std::collections::HashSet;

use super::{Answer, ErrorKind, Value, flag, integer, length, string};

// A count or a short pattern can ask for a string many times larger than
// the inputs. Refuse the request before reserving that amount of memory.
pub(super) const MAX_EXPANDED_BYTES: usize = 64 * 1024 * 1024;

fn strip<'text>(text: &'text str, part: &str, end: bool) -> Option<&'text str> {
    if end {
        text.strip_suffix(part)
    } else {
        text.strip_prefix(part)
    }
}

pub(super) fn edge(args: &[Value]) -> Answer {
    Ok(Value::from(
        strip(string(&args[0]), string(&args[1]), flag(&args[2])).is_some(),
    ))
}

pub(super) fn remove_edge(args: &[Value]) -> Answer {
    let text = string(&args[0]);
    let rest = strip(text, string(&args[1]), flag(&args[2]));
    Ok(rest.map_or_else(|| args[0].plain_ref().clone(), Value::from))
}

pub(super) fn find(args: &[Value]) -> Answer {
    let text = string(&args[0]);
    let part = string(&args[1]);
    let byte = if flag(&args[2]) {
        text.rfind(part)
    } else {
        text.find(part)
    };
    Ok(byte.map_or(Value::None, |byte| length(text[..byte].chars().count())))
}

pub(super) fn class(args: &[Value]) -> Answer {
    let text = string(&args[0]);
    let predicate = match string(&args[1]) {
        "whitespace" => char::is_whitespace,
        "alphabetic" => char::is_alphabetic,
        "numeric" => char::is_numeric,
        "ascii" => return Ok(Value::from(text.is_ascii())),
        _ => unreachable!("a character class"),
    };
    Ok(Value::from(!text.is_empty() && text.chars().all(predicate)))
}

fn append(output: &mut String, text: &str) -> Result<(), ErrorKind> {
    if text.len() > MAX_EXPANDED_BYTES.saturating_sub(output.len()) {
        return Err(ErrorKind::string_too_large());
    }
    output
        .try_reserve(text.len())
        .map_err(|_| ErrorKind::string_too_large())?;
    output.push_str(text);
    Ok(())
}

pub(super) fn replace(args: &[Value]) -> Answer {
    let text = string(&args[0]);
    let old = string(&args[1]);
    let new = string(&args[2]);
    let limit = match args[3].plain_ref() {
        Value::None => usize::MAX,
        Value::Int(limit) => {
            nonnegative(limit).unwrap_or_else(|| if limit < &0.into() { 0 } else { usize::MAX })
        }
        _ => unreachable!("an optional integer"),
    };
    let mut matches = text.match_indices(old).take(limit).peekable();
    if old == new || matches.peek().is_none() {
        return Ok(args[0].plain_ref().clone());
    }
    let mut output = String::new();
    let mut from = 0;
    for (start, matched) in matches {
        append(&mut output, &text[from..start])?;
        append(&mut output, new)?;
        from = start + matched.len();
    }
    append(&mut output, &text[from..])?;
    Ok(Value::from(output))
}

pub(super) fn transform(args: &[Value]) -> Answer {
    let text = string(&args[0]);
    let output = match string(&args[1]) {
        "upper" => text.to_uppercase(),
        "lower" => text.to_lowercase(),
        "reverse" => text.chars().rev().collect(),
        _ => unreachable!("a text transformation"),
    };
    Ok(Value::from(output))
}

pub(super) fn trim(args: &[Value]) -> Answer {
    let text = string(&args[0]);
    let side = string(&args[2]);
    let trimmed = match args[1].plain_ref() {
        Value::None => trim_where(text, side, char::is_whitespace),
        Value::String(chars) if chars.len() <= 64 => trim_where(text, side, |c| chars.contains(c)),
        Value::String(chars) => {
            // Short trims rarely need more than a couple of lookups. For
            // longer runs, scan a large set once instead of once per scalar.
            // Index only as far as needed, even for a very long set.
            let mut remaining = chars.chars();
            let mut seen = HashSet::new();
            let mut probes = 0;
            trim_where(text, side, |c| {
                if probes < 16 {
                    probes += 1;
                    return chars.contains(c);
                }
                seen.contains(&c)
                    || remaining.any(|next| {
                        seen.insert(next);
                        next == c
                    })
            })
        }
        _ => unreachable!("an optional string"),
    };
    if trimmed.len() == text.len() {
        return Ok(args[0].plain_ref().clone());
    }
    Ok(Value::from(trimmed))
}

fn trim_where<'a>(text: &'a str, side: &str, matches: impl FnMut(char) -> bool) -> &'a str {
    match side {
        "both" => text.trim_matches(matches),
        "start" => text.trim_start_matches(matches),
        "end" => text.trim_end_matches(matches),
        _ => unreachable!("a trimming direction"),
    }
}

fn nonnegative(number: &crate::Int) -> Option<usize> {
    usize::try_from(number.to_i64()?).ok()
}

fn reserve(size: usize) -> Option<String> {
    if size > MAX_EXPANDED_BYTES {
        return None;
    }
    let mut output = String::new();
    output.try_reserve_exact(size).ok()?;
    Some(output)
}

/// The caller has checked the size and reserved space for every copy.
fn append_copies(output: &mut String, text: &str, count: usize) {
    if count == 0 {
        return;
    }
    let start = output.len();
    output.push_str(text);
    // Copy whole patterns from the initialized prefix. Even the last,
    // shorter copy ends on a scalar boundary.
    let mut written = 1;
    while written < count {
        let next = written.min(count - written);
        output.extend_from_within(start..start + next * text.len());
        written += next;
    }
}

pub(super) fn repeat(args: &[Value]) -> Answer {
    let text = string(&args[0]);
    let count = integer(&args[1]);
    let repeated = || {
        if text.is_empty() && count >= &0.into() {
            return Some(String::new());
        }
        let count = nonnegative(count)?;
        let mut output = reserve(text.len().checked_mul(count)?)?;
        append_copies(&mut output, text, count);
        Some(output)
    };
    Ok(repeated().map_or(Value::None, Value::from))
}

pub(super) fn pad(args: &[Value]) -> Answer {
    let padded = || {
        let text = string(&args[0]);
        let width = nonnegative(integer(&args[1]))?;
        let add = width.saturating_sub(text.chars().count());
        if add == 0 {
            return Some(args[0].plain_ref().clone());
        }
        let fill = string(&args[2]);
        let chars = fill.chars().count();
        let repeats = add.checked_div(chars)?;
        let tail = fill
            .char_indices()
            .nth(add % chars)
            .map_or(fill.len(), |(byte, _)| byte);
        let size = repeats
            .checked_mul(fill.len())?
            .checked_add(tail)?
            .checked_add(text.len())?;
        let mut output = reserve(size)?;
        let at_end = flag(&args[3]);
        if at_end {
            output.push_str(text);
        }
        append_copies(&mut output, fill, repeats);
        output.push_str(&fill[..tail]);
        if !at_end {
            output.push_str(text);
        }
        Some(Value::from(output))
    };
    Ok(padded().unwrap_or(Value::None))
}

pub(super) fn indent(args: &[Value]) -> Answer {
    let text = string(&args[0]);
    let prefix = string(&args[1]);
    if prefix.is_empty() || text.chars().all(char::is_whitespace) {
        return Ok(args[0].plain_ref().clone());
    }
    let mut output = String::new();
    for line in text.split_inclusive('\n') {
        if !line.chars().all(char::is_whitespace) {
            append(&mut output, prefix)?;
        }
        append(&mut output, line)?;
    }
    Ok(Value::from(output))
}

pub(super) fn lines(args: &[Value]) -> Answer {
    Ok(Value::list(string(&args[0]).lines().map(Value::from)))
}

pub(super) fn split(args: &[Value]) -> Answer {
    let text = string(&args[0]);
    let limit = match args[2].plain_ref() {
        Value::None => usize::MAX,
        Value::Int(limit) if limit < &1.into() => 0,
        Value::Int(limit) => nonnegative(limit).unwrap_or(usize::MAX),
        _ => unreachable!("an optional integer"),
    };
    let pieces = match args[1].plain_ref() {
        Value::String(separator) => {
            Value::list(text.splitn(limit, separator.as_ref()).map(Value::from))
        }
        Value::None if limit == 1 => Value::list([args[0].plain_ref().clone()]),
        Value::None => Value::list(whitespace_pieces(text, limit).map(Value::from)),
        _ => unreachable!("an optional string"),
    };
    Ok(pieces)
}

fn whitespace_pieces(mut rest: &str, limit: usize) -> impl Iterator<Item = &str> {
    (0..limit).map_while(move |index| {
        rest = rest.trim_start_matches(char::is_whitespace);
        if rest.is_empty() {
            return None;
        }
        if index == limit - 1 {
            return Some(rest);
        }
        let (piece, tail) = rest.split_at(rest.find(char::is_whitespace).unwrap_or(rest.len()));
        rest = tail;
        Some(piece)
    })
}

pub(super) fn code_points(args: &[Value]) -> Answer {
    Ok(Value::list(
        string(&args[0])
            .chars()
            .map(|ch| Value::from(i64::from(ch as u32))),
    ))
}

pub(super) fn from_code_points(args: &[Value]) -> Answer {
    let Value::List(points) = args[0].plain_ref() else {
        unreachable!("a list")
    };
    let mut text = String::new();
    let mut bytes = [0; 4];
    for point in points.finished().expect("the list is complete") {
        let point = point.value().expect("the list is complete");
        let Some(ch) = integer(&point)
            .to_i64()
            .and_then(|point| u32::try_from(point).ok())
            .and_then(char::from_u32)
        else {
            return Ok(Value::None);
        };
        append(&mut text, ch.encode_utf8(&mut bytes))?;
    }
    Ok(Value::from(text))
}
