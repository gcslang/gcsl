//! The exact form of number literals. Strings are in [`crate::string`].
//!
//! The lexer splits numbers loosely; this module decides whether a number
//! token is well formed and, if so, what it says.
//!
//! - An integer is decimal, or hexadecimal, octal or binary after a
//!   lower-case `0x`, `0o` or `0b` prefix.
//! - A decimal integer other than zero cannot start with `0`, so that `017`
//!   is not mistaken for octal.
//! - A float has digits on both sides of its point, an exponent, or both:
//!   `1.5`, `1e9` and `1.5e-3`.
//! - `_` may separate digits, one at a time: `1_000_000`. It may also follow
//!   a radix prefix: `0x_ff`.

use rowan::{TextRange, TextSize};

/// What a well-formed number literal says.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Number {
    /// An integer: its digits in `radix`, without separators.
    Int {
        /// 2, 8, 10 or 16.
        radix: u32,
        /// At least one digit.
        digits: String,
    },
    /// A float: its decimal text, without separators, as Rust's `f64`
    /// parser accepts it.
    Float(String),
}

/// What is wrong with a malformed literal.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct LiteralError {
    /// The part of the literal at fault, relative to its start.
    pub range: TextRange,
    /// What is wrong.
    pub message: String,
    /// How to fix it, if there is something useful to say.
    pub help: Option<String>,
    /// A fix that replaces the part at fault, if there is one.
    pub fix: Option<LiteralFix>,
}

/// A fix for a [`LiteralError`]: text to put in place of the part at
/// fault.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct LiteralFix {
    /// What the fix does.
    pub message: String,
    /// What to put in place of the part at fault.
    pub replacement: String,
    /// Whether the fix is certainly what was meant, rather than a guess.
    pub certain: bool,
}

impl LiteralError {
    pub(crate) fn new(start: usize, end: usize, message: impl Into<String>) -> Self {
        Self {
            range: range(start, end),
            message: message.into(),
            help: None,
            fix: None,
        }
    }

    pub(crate) fn with_help(mut self, help: impl Into<String>) -> Self {
        self.help = Some(help.into());
        self
    }

    pub(crate) fn with_fix(
        mut self,
        message: impl Into<String>,
        replacement: impl Into<String>,
        certain: bool,
    ) -> Self {
        self.fix = Some(LiteralFix {
            message: message.into(),
            replacement: replacement.into(),
            certain,
        });
        self
    }
}

fn range(start: usize, end: usize) -> TextRange {
    let size = |offset: usize| TextSize::new(u32::try_from(offset).expect("literal is too long"));
    TextRange::new(size(start), size(end))
}

/// Reads the number literal `text`.
///
/// # Errors
///
/// The first thing wrong with `text`, if it is not a well-formed literal.
pub fn parse_number(text: &str) -> Result<Number, LiteralError> {
    let bytes = text.as_bytes();
    if bytes.len() >= 2
        && bytes[0] == b'0'
        && let Some((radix, name)) = radix_of(bytes[1].to_ascii_lowercase())
    {
        return radix_integer(text, radix, name);
    }
    decimal(text)
}

fn radix_of(letter: u8) -> Option<(u32, &'static str)> {
    match letter {
        b'x' => Some((16, "a hexadecimal")),
        b'o' => Some((8, "an octal")),
        b'b' => Some((2, "a binary")),
        _ => None,
    }
}

fn radix_integer(text: &str, radix: u32, name: &str) -> Result<Number, LiteralError> {
    let prefix = &text[..2];
    if prefix.bytes().any(|b| b.is_ascii_uppercase()) {
        let lower = prefix.to_ascii_lowercase();
        return Err(
            LiteralError::new(0, 2, "a radix prefix is written in lower case")
                .with_help(format!("write `{lower}`")),
        );
    }

    let body = &text[2..];
    for (offset, c) in body.char_indices() {
        if c != '_' && c.to_digit(radix).is_none() {
            let at = 2 + offset;
            return Err(LiteralError::new(
                at,
                at + c.len_utf8(),
                format!("`{c}` is not a digit of {name} number"),
            ));
        }
    }
    let digits: String = body.chars().filter(|&c| c != '_').collect();
    if digits.is_empty() {
        return Err(LiteralError::new(
            0,
            text.len(),
            format!("`{prefix}` needs digits after it"),
        ));
    }
    check_separators(body, 2, true)?;
    Ok(Number::Int { radix, digits })
}

/// The parts of a decimal number, as offsets into its text.
struct Parts {
    /// The integer part, which is never empty.
    int_end: usize,
    /// The fraction's digits, after the point.
    fraction: Option<(usize, usize)>,
    /// The exponent's digits, after the `e` and any sign.
    exponent: Option<(usize, usize)>,
    /// Anything after the number.
    suffix_start: usize,
}

fn split_decimal(text: &str) -> Parts {
    let bytes = text.as_bytes();
    let digits_from = |start: usize| {
        start
            + bytes[start..]
                .iter()
                .take_while(|b| b.is_ascii_digit() || **b == b'_')
                .count()
    };

    let int_end = digits_from(0);
    let mut end = int_end;

    let mut fraction = None;
    if bytes.get(end) == Some(&b'.') && bytes.get(end + 1).is_some_and(u8::is_ascii_digit) {
        let digits_end = digits_from(end + 1);
        fraction = Some((end + 1, digits_end));
        end = digits_end;
    }

    let mut exponent = None;
    if matches!(bytes.get(end), Some(b'e' | b'E')) {
        let digits_start = if matches!(bytes.get(end + 1), Some(b'+' | b'-')) {
            end + 2
        } else {
            end + 1
        };
        if bytes.get(digits_start).is_some_and(u8::is_ascii_digit) {
            let digits_end = digits_from(digits_start);
            exponent = Some((digits_start, digits_end));
            end = digits_end;
        }
    }

    Parts {
        int_end,
        fraction,
        exponent,
        suffix_start: end,
    }
}

fn decimal(text: &str) -> Result<Number, LiteralError> {
    let parts = split_decimal(text);
    debug_assert!(parts.int_end > 0, "a number token starts with a digit");

    if parts.suffix_start < text.len() {
        let suffix = &text[parts.suffix_start..];
        let error = if suffix.starts_with(['e', 'E']) {
            LiteralError::new(parts.suffix_start, text.len(), "the exponent has no digits")
                .with_help("write an exponent such as `1e9` or `1.5e-3`")
        } else {
            LiteralError::new(
                parts.suffix_start,
                text.len(),
                format!("`{suffix}` cannot follow a number"),
            )
        };
        return Err(error);
    }

    check_separators(&text[..parts.int_end], 0, false)?;
    for (start, end) in [parts.fraction, parts.exponent].into_iter().flatten() {
        check_separators(&text[start..end], start, false)?;
    }

    if parts.fraction.is_none() && parts.exponent.is_none() {
        let digits: String = text.chars().filter(|&c| c != '_').collect();
        if digits.len() > 1 && digits.starts_with('0') && digits.bytes().any(|b| b != b'0') {
            return Err(
                LiteralError::new(0, text.len(), "a number cannot start with `0`")
                    .with_help("remove the leading zeros, or write `0o` before an octal number"),
            );
        }
        return Ok(Number::Int { radix: 10, digits });
    }
    Ok(Number::Float(text.chars().filter(|&c| c != '_').collect()))
}

/// Checks that each `_` in `digits`, which starts at `offset` in the
/// literal, sits between two digits. If `after_prefix`, one may also lead.
fn check_separators(digits: &str, offset: usize, after_prefix: bool) -> Result<(), LiteralError> {
    let bytes = digits.as_bytes();
    for (index, &byte) in bytes.iter().enumerate() {
        if byte != b'_' {
            continue;
        }
        let leads = index == 0;
        let follows_digit = index > 0 && bytes[index - 1] != b'_';
        let precedes_digit = bytes.get(index + 1).is_some_and(|&b| b != b'_');
        if precedes_digit && (follows_digit || (leads && after_prefix)) {
            continue;
        }
        let at = offset + index;
        return Err(LiteralError::new(
            at,
            at + 1,
            "`_` must sit between two digits",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn int(radix: u32, digits: &str) -> Result<Number, LiteralError> {
        Ok(Number::Int {
            radix,
            digits: digits.to_owned(),
        })
    }

    fn float(text: &str) -> Result<Number, LiteralError> {
        Ok(Number::Float(text.to_owned()))
    }

    fn error_at(text: &str) -> (usize, usize, String) {
        let error = parse_number(text).expect_err("literal should be malformed");
        (
            error.range.start().into(),
            error.range.end().into(),
            error.message,
        )
    }

    #[test]
    fn well_formed_integers() {
        assert_eq!(parse_number("0"), int(10, "0"));
        assert_eq!(parse_number("00"), int(10, "00"));
        assert_eq!(parse_number("0_0"), int(10, "00"));
        assert_eq!(parse_number("1_000_000"), int(10, "1000000"));
        assert_eq!(parse_number("0xff_FF"), int(16, "ffFF"));
        assert_eq!(parse_number("0x_ff"), int(16, "ff"));
        assert_eq!(parse_number("0o17"), int(8, "17"));
        assert_eq!(parse_number("0b1010"), int(2, "1010"));
    }

    #[test]
    fn well_formed_floats() {
        assert_eq!(parse_number("1.5"), float("1.5"));
        assert_eq!(parse_number("007.5"), float("007.5"));
        assert_eq!(parse_number("1e9"), float("1e9"));
        assert_eq!(parse_number("1.5E-3"), float("1.5E-3"));
        assert_eq!(parse_number("1_000.000_1e1_0"), float("1000.0001e10"));
    }

    #[test]
    fn misplaced_separators() {
        let message = "`_` must sit between two digits".to_owned();
        assert_eq!(error_at("1__0"), (1, 2, message.clone()));
        assert_eq!(error_at("1_"), (1, 2, message.clone()));
        assert_eq!(error_at("1_.5"), (1, 2, message.clone()));
        assert_eq!(error_at("1.5_"), (3, 4, message.clone()));
        assert_eq!(error_at("1.5_e3"), (3, 4, message.clone()));
        assert_eq!(error_at("0x__f"), (2, 3, message.clone()));
        assert_eq!(error_at("0xf_"), (3, 4, message));
    }

    #[test]
    fn leading_zeros() {
        assert_eq!(
            error_at("007"),
            (0, 3, "a number cannot start with `0`".to_owned())
        );
        assert_eq!(
            error_at("0_7"),
            (0, 3, "a number cannot start with `0`".to_owned())
        );
    }

    #[test]
    fn radix_mistakes() {
        assert_eq!(
            error_at("0X1f"),
            (0, 2, "a radix prefix is written in lower case".to_owned())
        );
        assert_eq!(
            error_at("0x"),
            (0, 2, "`0x` needs digits after it".to_owned())
        );
        assert_eq!(
            error_at("0x_"),
            (0, 3, "`0x` needs digits after it".to_owned())
        );
        assert_eq!(
            error_at("0o18"),
            (3, 4, "`8` is not a digit of an octal number".to_owned())
        );
        assert_eq!(
            error_at("0xfg"),
            (
                3,
                4,
                "`g` is not a digit of a hexadecimal number".to_owned()
            )
        );
    }

    #[test]
    fn suffixes() {
        assert_eq!(
            error_at("1foo"),
            (1, 4, "`foo` cannot follow a number".to_owned())
        );
        assert_eq!(
            error_at("1e"),
            (1, 2, "the exponent has no digits".to_owned())
        );
        assert_eq!(
            error_at("1.5x"),
            (3, 4, "`x` cannot follow a number".to_owned())
        );
    }
}
