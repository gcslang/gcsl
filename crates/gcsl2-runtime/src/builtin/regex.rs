//! Regular expressions. Values carry the pattern text so they can be
//! shared and compared like any other value. Keep only a few compiled
//! patterns per thread, including the one a lazy search is pulling from.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use ::regex::{Captures, Regex, RegexBuilder};

use super::text::{append, count_limit};
use super::{Answer, Builtin, ErrorKind, Value, flag, integer, length, string};

#[derive(Clone, Copy, PartialEq)]
enum Anchor {
    Anywhere,
    Whole,
    End,
}

struct Pattern {
    source: Box<str>,
    anchor: Anchor,
    compiled: Rc<Regex>,
}

thread_local! {
    static PATTERNS: RefCell<VecDeque<Pattern>> = const { RefCell::new(VecDeque::new()) };
}

fn compile(source: &str, anchor: Anchor) -> Result<Rc<Regex>, ::regex::Error> {
    PATTERNS.with_borrow_mut(|patterns| {
        if let Some(i) = patterns
            .iter()
            .position(|p| p.anchor == anchor && &*p.source == source)
        {
            let hit = patterns.remove(i).unwrap();
            let compiled = hit.compiled.clone();
            patterns.push_front(hit);
            return Ok(compiled);
        }
        let regex = match anchor {
            Anchor::Anywhere => Regex::new(source)?,
            // Checking only the end of the engine's preferred match would
            // miss alternatives that consume more text, e.g. a|ab on ab.
            Anchor::Whole | Anchor::End => {
                let start = if anchor == Anchor::Whole { r"\A" } else { "" };
                let anchored = |newline: &str| {
                    RegexBuilder::new(&format!(r"{start}(?:{source}{newline})\z"))
                        .nest_limit(256)
                        .build()
                };
                // In extended mode a trailing comment can swallow the
                // closing delimiter. Terminate it with a newline.
                anchored("").or_else(|_| anchored("\n"))?
            }
        };
        let compiled = Rc::new(regex);
        const CAPACITY: usize = 8;
        if patterns.len() == CAPACITY {
            patterns.pop_back();
        }
        patterns.push_front(Pattern {
            source: source.into(),
            anchor,
            compiled: compiled.clone(),
        });
        Ok(compiled)
    })
}

impl Builtin {
    /// The same pattern check for tagged literals and computed patterns.
    pub fn regex_error(source: &str) -> Option<String> {
        compile(source, Anchor::Anywhere)
            .err()
            .map(|e| e.to_string())
    }
}

pub(super) fn error(args: &[Value]) -> Answer {
    Ok(Builtin::regex_error(string(&args[0])).map_or(Value::None, Value::from))
}

fn checked(source: &Value, anchor: Anchor) -> Result<Rc<Regex>, ErrorKind> {
    compile(string(source), anchor).map_err(|e| ErrorKind::Aborted(Some(e.to_string().into())))
}

pub(super) fn escape(args: &[Value]) -> Answer {
    // Hex escapes also quote whitespace in extended mode.
    use std::fmt::Write;
    let literal = ::regex::escape(string(&args[0]));
    if !literal.contains(char::is_whitespace) {
        return Ok(Value::from(literal));
    }
    let mut escaped = String::with_capacity(literal.len());
    for c in literal.chars() {
        if c.is_whitespace() {
            write!(escaped, r"\x{{{:x}}}", u32::from(c)).unwrap();
        } else {
            escaped.push(c);
        }
    }
    Ok(Value::from(escaped))
}

pub(super) fn test(args: &[Value]) -> Answer {
    let text = string(&args[0]);
    Ok(Value::from(match string(&args[2]) {
        "whole" => checked(&args[1], Anchor::Whole)?.is_match(text),
        "part" => checked(&args[1], Anchor::Anywhere)?.is_match(text),
        "start" => checked(&args[1], Anchor::Anywhere)?
            .find(text)
            .is_some_and(|m| m.start() == 0),
        "end" => checked(&args[1], Anchor::End)?.is_match(text),
        _ => unreachable!("a regex test"),
    }))
}

pub(super) fn index(args: &[Value]) -> Answer {
    let text = string(&args[0]);
    let regex = checked(&args[1], Anchor::Anywhere)?;
    let found = if flag(&args[2]) {
        regex.find_iter(text).last()
    } else {
        regex.find(text)
    };
    Ok(found.map_or(Value::None, |m| length(text[..m.start()].chars().count())))
}

pub(super) fn remove(args: &[Value]) -> Answer {
    let text = string(&args[0]);
    let end = flag(&args[2]);
    let regex = checked(&args[1], if end { Anchor::End } else { Anchor::Anywhere })?;
    Ok(match regex.find(text) {
        Some(m) if end => Value::from(&text[..m.start()]),
        Some(m) if m.start() == 0 => Value::from(&text[m.end()..]),
        _ => args[0].plain_ref().clone(),
    })
}

pub(super) fn next(args: &[Value]) -> Answer {
    let text = string(&args[0]);
    let regex = checked(&args[1], Anchor::Anywhere)?;
    let after = integer(&args[2]).to_i64();
    let offset = if after == Some(-1) {
        0
    } else {
        count_limit(&args[2])
    };
    let Some(tail) = text.get(offset..) else {
        return Ok(Value::None);
    };
    // Preserve the full input for anchors and word boundaries. Match the
    // engine's iterator: skip an empty match abutting the previous match.
    let Some(mut captures) = regex.captures_at(text, offset) else {
        return Ok(Value::None);
    };
    if after != Some(-1) && captures[0].is_empty() && captures.get(0).unwrap().start() == offset {
        let Some(ch) = tail.chars().next() else {
            return Ok(Value::None);
        };
        let Some(next) = regex.captures_at(text, offset + ch.len_utf8()) else {
            return Ok(Value::None);
        };
        captures = next;
    }
    let found = captures.get(0).unwrap();
    // Count only new scalars as a list advances, never the whole prefix.
    let first = count_limit(&args[3]).saturating_add(text[offset..found.start()].chars().count());
    let past = first.saturating_add(found.as_str().chars().count());
    if i64::try_from(past).is_err() {
        return Ok(Value::None);
    }
    let groups = captures
        .iter()
        .skip(1)
        .map(|m| m.map_or(Value::None, |m| Value::from(m.as_str())));
    let names = regex
        .capture_names()
        .skip(1)
        .map(|name| name.map_or(Value::None, Value::from));
    Ok(Value::object([
        ("matched", Value::from(found.as_str())),
        ("fromByte", length(found.start())),
        ("toByte", length(found.end())),
        ("first", length(first)),
        ("past", length(past)),
        ("names", Value::list(names)),
        ("captures", Value::list(groups)),
    ]))
}

// Expand a template a piece at a time, checking the output limit *before*
// copying a potentially large capture, including repeated references.
fn expand(out: &mut String, captures: &Captures<'_>, mut template: &str) -> Result<(), ErrorKind> {
    while let Some((literal, rest)) = template.split_once('$') {
        append(out, literal)?;
        template = rest;
        if let Some(rest) = template.strip_prefix('$') {
            append(out, "$")?;
            template = rest;
            continue;
        }
        let group = if let Some((name, rest)) =
            template.strip_prefix('{').and_then(|s| s.split_once('}'))
        {
            template = rest;
            name
        } else {
            let digits = template.bytes().take_while(u8::is_ascii_digit).count();
            if digits == 0 {
                append(out, "$")?;
                continue;
            }
            let (number, rest) = template.split_at(digits);
            template = rest;
            number
        };
        let matched = match group.parse::<usize>() {
            Ok(index) => captures.get(index),
            Err(_) => captures.name(group),
        };
        if let Some(m) = matched {
            append(out, m.as_str())?;
        }
    }
    append(out, template)
}

pub(super) fn replace(args: &[Value]) -> Answer {
    let text = string(&args[0]);
    let regex = checked(&args[1], Anchor::Anywhere)?;
    let replacement = string(&args[2]);
    let mut out = String::new();
    let mut from = 0;
    for captures in regex.captures_iter(text).take(count_limit(&args[3])) {
        let found = captures.get(0).unwrap();
        append(&mut out, &text[from..found.start()])?;
        expand(&mut out, &captures, replacement)?;
        from = found.end();
    }
    append(&mut out, &text[from..])?;
    Ok(Value::from(out))
}

pub(super) fn splice(args: &[Value]) -> Answer {
    let text = string(&args[0]);
    let Value::List(edits) = args[1].plain_ref() else {
        unreachable!("a list")
    };
    let mut out = String::new();
    let mut from = 0;
    for edit in edits.finished().expect("the list is complete") {
        let edit = edit.value().expect("the edit is complete");
        let Value::Object(edit) = edit.plain_ref() else {
            unreachable!("a replacement")
        };
        let start = count_limit(&edit.get("start").unwrap());
        let end = count_limit(&edit.get("end").unwrap());
        let Some(before) = text
            .get(from..start)
            .filter(|_| start <= end && text.is_char_boundary(end))
        else {
            return Err(ErrorKind::Aborted(Some(
                "invalid replacement bounds".into(),
            )));
        };
        append(&mut out, before)?;
        append(&mut out, string(&edit.get("text").unwrap()))?;
        from = end;
    }
    append(&mut out, &text[from..])?;
    Ok(Value::from(out))
}

pub(super) fn split(args: &[Value]) -> Answer {
    let text = string(&args[0]);
    let regex = checked(&args[1], Anchor::Anywhere)?;
    Ok(Value::list(
        regex.splitn(text, count_limit(&args[2])).map(Value::from),
    ))
}
