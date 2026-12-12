//! Names, as they are written and as they are shown.
//!
//! A name is written plainly, as in `zlib-ng`, or in backticks, as in
//! `` `rust-1.83` ``. Backticks allow any text except a backtick, a line
//! break or `@`, including keywords: `` `let` `` is a name. They change only
//! how a name is written, never what it is, so `` `zlib` `` and `zlib` are
//! the same name. `@` is left out so that `test@boots` always means a
//! definition `boots` of the kind `test`.

use std::borrow::Cow;

use crate::SyntaxKind;

/// Whether `name` can be written without backticks: it reads as exactly one
/// name, not as a keyword or several tokens.
pub fn is_plain(name: &str) -> bool {
    crate::lexer::is_plain(name)
}

/// `name` as it must be written: plainly if it can be, otherwise in
/// backticks.
pub fn display(name: &str) -> Cow<'_, str> {
    if is_plain(name) {
        Cow::Borrowed(name)
    } else {
        Cow::Owned(format!("`{name}`"))
    }
}

/// Why a name in backticks is malformed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum QuotedNameError {
    /// The line ends before the closing backtick.
    Unclosed,
    /// There is nothing between the backticks.
    Empty,
    /// It holds `@`, which separates a kind from a definition's name.
    At,
}

/// The name a token of `kind` with `text` stands for, or why it is
/// malformed. `kind` must be a name.
///
/// # Errors
///
/// If a name in backticks is unclosed or empty, or holds `@`.
pub fn text(kind: SyntaxKind, text: &str) -> Result<&str, QuotedNameError> {
    debug_assert!(kind.is_name(), "{kind:?} is not a name");
    if kind == SyntaxKind::Ident {
        return Ok(text);
    }
    let inner = text
        .strip_prefix('`')
        .and_then(|rest| rest.strip_suffix('`'))
        .ok_or(QuotedNameError::Unclosed)?;
    if inner.is_empty() {
        return Err(QuotedNameError::Empty);
    }
    if inner.contains('@') {
        return Err(QuotedNameError::At);
    }
    Ok(inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_names_are_exactly_single_identifier_tokens() {
        let parts = [
            "", "a", "_", "-", "+", "1", "fn", "let", "and", "c++", "dev-2", ".", ":", "@", "`",
            "\n", "\r", " ", "λ", "🧩", "\"", "\u{0}", "#",
        ];
        for a in parts {
            for b in parts {
                for c in parts {
                    let name = format!("{a}{b}{c}");
                    let tokens = crate::lexer::lex(&name);
                    let expected = matches!(tokens[..], [token] if token.kind == SyntaxKind::Ident);
                    assert_eq!(is_plain(&name), expected, "{name:?}");
                }
            }
        }
    }

    #[test]
    fn names_that_need_backticks() {
        for name in ["zlib", "zlib-ng-devel", "c++", "_x", "truest", "let-x"] {
            assert!(is_plain(name), "{name}");
            assert_eq!(display(name), name);
        }
        for (name, shown) in [
            ("rust-1.83", "`rust-1.83`"),
            ("let", "`let`"),
            ("and", "`and`"),
            ("3d", "`3d`"),
            ("a b", "`a b`"),
            ("", "``"),
        ] {
            assert!(!is_plain(name), "{name}");
            assert_eq!(display(name), shown);
        }
    }

    #[test]
    fn quoted_names() {
        let quoted = SyntaxKind::QuotedIdent;
        assert_eq!(text(quoted, "`rust-1.83`"), Ok("rust-1.83"));
        assert_eq!(text(quoted, "`let`"), Ok("let"));
        assert_eq!(text(quoted, "`abc"), Err(QuotedNameError::Unclosed));
        assert_eq!(text(quoted, "`"), Err(QuotedNameError::Unclosed));
        assert_eq!(text(quoted, "``"), Err(QuotedNameError::Empty));
        assert_eq!(text(quoted, "`test@boots`"), Err(QuotedNameError::At));
        assert_eq!(text(SyntaxKind::Ident, "x"), Ok("x"));
    }
}
