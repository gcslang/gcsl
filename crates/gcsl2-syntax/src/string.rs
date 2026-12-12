//! The text of string literals: what is allowed in it, and what it says.
//!
//! The lexer keeps a string's text exactly as written. [`check_text`]
//! finds what is wrong with it, and [`cook`] works out the text a string
//! stands for, in two steps:
//!
//! 1. **Indentation.** A string whose text starts with a line break is
//!    multi-line. That first line break is dropped, and so is the last one
//!    if only spaces and tabs follow it before the closing quotes. Then the
//!    spaces and tabs that start every line that is not blank are removed
//!    from the start of every line.
//! 2. **Escapes**, unless the string is raw: `\n`, `\r`, `\t`, `\\`, `\"`
//!    and `\u{…}`, and `\` at the end of a line, which joins the line to the
//!    next. `{{` and `}}` stand for one brace each.
//!
//! Indentation is removed first, from the text as written, so an escape
//! such as `\t` is never taken for indentation, and the line after a `\`
//! that joins two lines has its indentation removed before it is joined.

use crate::literal::LiteralError;

/// A part of a string, as written.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Piece<'t> {
    /// Text, as written.
    Text(&'t str),
    /// An interpolation, `{expression}`.
    Interpolation,
}

/// A part of a string, as it is meant.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Cooked {
    /// Text, with its indentation removed and its escapes replaced.
    Text(String),
    /// An interpolation, in the same place among the pieces.
    Interpolation,
}

/// The problems in `text`, a piece of a string that is not raw: unknown or
/// malformed escapes, and braces that are not doubled. Ranges are relative
/// to `text`.
pub fn check_text(text: &str) -> Vec<LiteralError> {
    let mut errors = Vec::new();
    let mut chars = text.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        match c {
            '\\' => {
                let Some(&(next_at, next)) = chars.peek() else {
                    // Only an unclosed string ends in `\`; that is reported
                    // already.
                    continue;
                };
                chars.next();
                match next {
                    'n' | 'r' | 't' | '\\' | '"' | '\n' | '\r' => {}
                    'u' => {
                        let len = match unicode_escape(&text[at..]) {
                            Ok((_, len)) => len,
                            Err(error) => {
                                let len = usize::from(error.range.end());
                                errors.push(error.offset(at));
                                len
                            }
                        };
                        // Skip the rest of the escape, braces included.
                        while chars.peek().is_some_and(|&(index, _)| index < at + len) {
                            chars.next();
                        }
                    }
                    _ => {
                        let end = next_at + next.len_utf8();
                        // Doubling the backslash alone would leave a bare
                        // brace, possibly starting an interpolation.
                        let (message, replacement) = if matches!(next, '{' | '}') {
                            (
                                "to write both characters literally, double them",
                                format!("\\\\{next}{next}"),
                            )
                        } else {
                            ("to write a backslash, double it", format!("\\\\{next}"))
                        };
                        errors.push(
                            LiteralError::new(at, end, format!("`\\{next}` is not an escape"))
                                .with_help(
                                    "the escapes are `\\n`, `\\r`, `\\t`, `\\\\`, `\\\"` and `\\u{…}`",
                                )
                                .with_fix(message, replacement, false),
                        );
                    }
                }
            }
            '{' | '}' if chars.peek().map(|&(_, next)| next) == Some(c) => {
                chars.next();
            }
            '}' => errors.push(
                LiteralError::new(at, at + 1, "a `}` in a string must be doubled")
                    .with_help("`{` starts an interpolation, and `}` ends one")
                    .with_fix("to write a brace, double it", "}}", true),
            ),
            _ => {}
        }
    }
    errors
}

impl LiteralError {
    fn offset(mut self, by: usize) -> Self {
        let by = rowan::TextSize::new(u32::try_from(by).expect("literal is too long"));
        self.range += by;
        self
    }
}

/// The character a `\u{…}` escape at the start of `text` stands for, and
/// how many bytes it takes.
fn unicode_escape(text: &str) -> Result<(char, usize), LiteralError> {
    let malformed = |end: usize| {
        LiteralError::new(0, end, "`\\u` needs a code point in braces")
            .with_help("write it in hexadecimal, as in `\\u{1F600}`")
    };
    let rest = &text[2..];
    if !rest.starts_with('{') {
        return Err(malformed(2));
    }
    let Some(close) = rest.find('}') else {
        return Err(malformed(2));
    };
    let digits = &rest[1..close];
    let end = 2 + close + 1;
    if digits.is_empty() || digits.len() > 6 || !digits.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(malformed(end));
    }
    let value = u32::from_str_radix(digits, 16).expect("checked above");
    match char::from_u32(value) {
        Some(c) => Ok((c, end)),
        None => Err(
            LiteralError::new(0, end, format!("`{digits}` is not a Unicode character"))
                .with_help("a code point must be at most `10FFFF`, and not a surrogate"),
        ),
    }
}

/// What the pieces of a string stand for. Malformed escapes, which
/// [`check_text`] reports, are kept as written.
pub fn cook(pieces: &[Piece<'_>], raw: bool) -> Vec<Cooked> {
    let mut texts: Vec<Option<String>> = pieces
        .iter()
        .map(|piece| match piece {
            Piece::Text(text) => Some((*text).to_owned()),
            Piece::Interpolation => None,
        })
        .collect();
    strip_indentation(&mut texts);
    texts
        .into_iter()
        .map(|text| match text {
            Some(text) if raw => Cooked::Text(text),
            Some(text) => Cooked::Text(unescape(&text)),
            None => Cooked::Interpolation,
        })
        .collect()
}

/// The length of the line break at the start of `text`, if there is one.
fn line_break_at(text: &str) -> Option<usize> {
    if text.starts_with("\r\n") {
        Some(2)
    } else if text.starts_with(['\n', '\r']) {
        Some(1)
    } else {
        None
    }
}

/// Where a line starts: in which text, and where in it.
struct Line {
    text: usize,
    start: usize,
    /// The spaces and tabs it starts with.
    indent: String,
    /// Whether it has nothing but spaces and tabs.
    blank: bool,
}

/// Removes the indentation of a multi-line string, whose pieces are
/// `texts`, `None` standing for an interpolation.
fn strip_indentation(texts: &mut [Option<String>]) {
    let Some(Some(first)) = texts.first_mut() else {
        return;
    };
    let Some(first_break) = line_break_at(first) else {
        return;
    };
    first.drain(..first_break);

    // The last line goes, with the line break before it, if it has nothing
    // but spaces and tabs before the closing quotes. If it is the first
    // line, its line break has gone already.
    let all = lines(texts);
    if let Some(last) = all.last()
        && last.blank
    {
        let text = texts[last.text].as_mut().expect("lines start in text");
        let break_len = match all.len() {
            1 => 0,
            _ if text[..last.start].ends_with("\r\n") => 2,
            _ => 1,
        };
        text.truncate(last.start - break_len);
    }
    let lines = lines(texts);

    let mut common: Option<&str> = None;
    for line in lines.iter().filter(|line| !line.blank) {
        common = Some(match common {
            None => &line.indent,
            Some(common) => common_prefix(common, &line.indent),
        });
    }
    let common = common.unwrap_or("").to_owned();
    if common.is_empty() {
        return;
    }
    // Remove from the last line first, so earlier offsets stay right.
    for line in lines.iter().rev() {
        let remove = common_prefix(&common, &line.indent).len();
        let text = texts[line.text].as_mut().expect("lines start in text");
        text.drain(line.start..line.start + remove);
    }
}

/// The lines of the string whose pieces are `texts`, after its first line
/// break is dropped, but before its last is.
fn lines(texts: &[Option<String>]) -> Vec<Line> {
    let mut lines: Vec<Line> = Vec::new();
    let mut at_line_start = true;
    for (index, text) in texts.iter().enumerate() {
        let Some(text) = text else {
            // An interpolation is on its line, which is not blank.
            if let Some(line) = lines.last_mut() {
                line.blank = false;
            }
            at_line_start = false;
            continue;
        };
        let mut offset = 0;
        loop {
            if at_line_start {
                let indent: String = text[offset..]
                    .chars()
                    .take_while(|c| matches!(c, ' ' | '\t'))
                    .collect();
                lines.push(Line {
                    text: index,
                    start: offset,
                    indent,
                    blank: true,
                });
                at_line_start = false;
            }
            let rest = &text[offset..];
            let line_end = rest.find(['\n', '\r']).unwrap_or(rest.len());
            if rest[..line_end].chars().any(|c| !matches!(c, ' ' | '\t')) {
                lines.last_mut().expect("a line has started").blank = false;
            }
            offset += line_end;
            match line_break_at(&text[offset..]) {
                Some(len) => {
                    offset += len;
                    at_line_start = true;
                }
                None => break,
            }
        }
    }
    if lines.is_empty() {
        lines.push(Line {
            text: 0,
            start: 0,
            indent: String::new(),
            blank: true,
        });
    }
    lines
}

fn common_prefix<'a>(a: &'a str, b: &str) -> &'a str {
    let len = a.bytes().zip(b.bytes()).take_while(|(x, y)| x == y).count();
    &a[..len]
}

/// `text` with its escapes replaced, and doubled braces made single.
fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        match c {
            '\\' => {
                let next = rest[1..].chars().next();
                let (replacement, len): (Option<char>, usize) = match next {
                    Some('n') => (Some('\n'), 2),
                    Some('r') => (Some('\r'), 2),
                    Some('t') => (Some('\t'), 2),
                    Some('\\') => (Some('\\'), 2),
                    Some('"') => (Some('"'), 2),
                    Some('\n') => (None, 2),
                    Some('\r') if rest[1..].starts_with("\r\n") => (None, 3),
                    Some('\r') => (None, 2),
                    Some('u') => match unicode_escape(rest) {
                        Ok((c, len)) => (Some(c), len),
                        Err(_) => (Some('\\'), 1),
                    },
                    _ => (Some('\\'), 1),
                };
                out.extend(replacement);
                rest = &rest[len..];
            }
            '{' | '}' if rest[1..].starts_with(c) => {
                out.push(c);
                rest = &rest[2..];
            }
            c => {
                out.push(c);
                rest = &rest[c.len_utf8()..];
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cooked(text: &str) -> String {
        match &cook(&[Piece::Text(text)], false)[..] {
            [Cooked::Text(text)] => text.clone(),
            other => panic!("{other:?}"),
        }
    }

    fn errors(text: &str) -> Vec<(usize, usize, String)> {
        check_text(text)
            .into_iter()
            .map(|error| {
                (
                    error.range.start().into(),
                    error.range.end().into(),
                    error.message,
                )
            })
            .collect()
    }

    #[test]
    fn a_literal_backslash_fix_keeps_the_character_after_it() {
        for text in [r"\{", r"\}", r"\q", r"\😀"] {
            let [error] = &check_text(text)[..] else {
                panic!("expected one unknown escape for {text:?}");
            };
            let fixed = &error.fix.as_ref().unwrap().replacement;
            assert!(check_text(fixed).is_empty(), "{fixed}");
            assert_eq!(cooked(fixed), text);
        }
    }

    #[test]
    fn escapes() {
        assert_eq!(cooked(r#"a\nb\tc\\d\"e\rf"#), "a\nb\tc\\d\"e\rf");
        assert_eq!(cooked(r"\u{41}\u{1F600}"), "A😀");
        assert_eq!(cooked("one \\\ntwo"), "one two");
        assert_eq!(cooked("one \\\r\ntwo"), "one two");
        assert_eq!(cooked("{{x}}"), "{x}");
    }

    #[test]
    fn bad_escapes_are_reported() {
        assert_eq!(
            errors(r"a\qb"),
            [(1, 3, "`\\q` is not an escape".to_owned())]
        );
        assert_eq!(
            errors(r"\u41"),
            [(0, 2, "`\\u` needs a code point in braces".to_owned())]
        );
        assert_eq!(
            errors(r"\u{110000}"),
            [(0, 10, "`110000` is not a Unicode character".to_owned())]
        );
        assert_eq!(
            errors(r"\u{D800}"),
            [(0, 8, "`D800` is not a Unicode character".to_owned())]
        );
        assert_eq!(
            errors("a}b}}"),
            [(1, 2, "a `}` in a string must be doubled".to_owned())]
        );
        assert!(errors(r#"\n\r\t\\\"\u{0}{{}}"#).is_empty());
    }

    #[test]
    fn indentation_is_removed_from_multi_line_strings() {
        assert_eq!(cooked("\n    a\n      b\n    c\n    "), "a\n  b\nc");
        // Blank lines do not count, and lose what indentation they have.
        assert_eq!(cooked("\n  a\n\n  b\n"), "a\n\nb");
        assert_eq!(cooked("\n  a\n \n  b"), "a\n\nb");
        // A last line with text keeps its line break.
        assert_eq!(cooked("\n  a\n  b"), "a\nb");
        // Tabs count as written.
        assert_eq!(cooked("\n\ta\n\t\tb\n"), "a\n\tb");
        assert_eq!(cooked("\r\n  a\r\n  b\r\n  "), "a\r\nb");
        assert_eq!(cooked("\n"), "");
        assert_eq!(cooked("\n  "), "");
    }

    #[test]
    fn a_string_that_does_not_start_with_a_line_break_keeps_its_text() {
        assert_eq!(cooked("  a\n  b\n"), "  a\n  b\n");
    }

    #[test]
    fn indentation_is_removed_before_escapes() {
        // `\t` is not indentation, and a joined line loses its indentation.
        assert_eq!(cooked("\n  \\ta\n  b \\\n  c\n"), "\ta\nb c");
    }

    #[test]
    fn interpolations_are_on_their_lines() {
        let pieces = [
            Piece::Text("\n    a "),
            Piece::Interpolation,
            Piece::Text("\n    "),
            Piece::Interpolation,
            Piece::Text(" b\n    "),
        ];
        assert_eq!(
            cook(&pieces, false),
            [
                Cooked::Text("a ".to_owned()),
                Cooked::Interpolation,
                Cooked::Text("\n".to_owned()),
                Cooked::Interpolation,
                Cooked::Text(" b".to_owned()),
            ]
        );
    }

    #[test]
    fn raw_strings_keep_escapes_but_lose_indentation() {
        let pieces = [Piece::Text("\n  a\\n{{\n  ")];
        assert_eq!(cook(&pieces, true), [Cooked::Text("a\\n{{".to_owned())]);
    }
}
