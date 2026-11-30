//! Splitting source text into tokens.
//!
//! The lexer never fails. Every byte of the input belongs to exactly one
//! token, and a character that starts no token becomes an
//! [`SyntaxKind::ErrorToken`] for the parser to report. Number tokens are
//! split loosely, taking any letters and digits that follow, so that `1foo`
//! is one malformed number, not a number followed by a name; their exact
//! form is checked by [`crate::literal`].

use crate::SyntaxKind;

/// A token: its kind and its length in bytes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Token {
    /// What it is.
    pub kind: SyntaxKind,
    /// How many bytes of the input it covers.
    pub len: u32,
}

/// Splits `text` into tokens covering all of it.
///
/// # Panics
///
/// If `text` is 4 GiB or longer.
pub fn lex(text: &str) -> Vec<Token> {
    assert!(u32::try_from(text.len()).is_ok(), "source text is too long");
    let mut lexer = Lexer { text, pos: 0 };
    let mut tokens = Vec::new();
    while lexer.pos < text.len() {
        let start = lexer.pos;
        let kind = lexer.token();
        let len = u32::try_from(lexer.pos - start).expect("checked above");
        tokens.push(Token { kind, len });
    }
    tokens
}

struct Lexer<'t> {
    text: &'t str,
    pos: usize,
}

impl Lexer<'_> {
    fn peek(&self, ahead: usize) -> Option<char> {
        self.text[self.pos..].chars().nth(ahead)
    }

    fn bump(&mut self) -> char {
        let c = self.peek(0).expect("bump past the end of the input");
        self.pos += c.len_utf8();
        c
    }

    fn eat(&mut self, c: char) -> bool {
        if self.peek(0) == Some(c) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn eat_while(&mut self, mut predicate: impl FnMut(char) -> bool) {
        while self.peek(0).is_some_and(&mut predicate) {
            self.bump();
        }
    }

    fn token(&mut self) -> SyntaxKind {
        use SyntaxKind as K;
        let c = self.bump();
        match c {
            c if c.is_whitespace() => {
                self.eat_while(char::is_whitespace);
                K::Whitespace
            }
            '0'..='9' => self.number(c),
            c if c.is_ascii_alphabetic() || c == '_' => self.word(),
            '`' => {
                // A name in backticks runs to the closing backtick, or to the
                // end of the line if there is none, for the parser to report.
                self.eat_while(|c| c != '`' && c != '\n' && c != '\r');
                self.eat('`');
                K::QuotedIdent
            }
            '+' => self.then_eq(K::Plus, K::PlusEq),
            '-' => self.then_eq(K::Minus, K::MinusEq),
            '*' if self.eat('*') => self.then_eq(K::Star2, K::Star2Eq),
            '*' => self.then_eq(K::Star, K::StarEq),
            '/' if self.eat('/') => self.then_eq(K::Slash2, K::Slash2Eq),
            '/' => self.then_eq(K::Slash, K::SlashEq),
            '%' => self.then_eq(K::Percent, K::PercentEq),
            '=' if self.eat('=') => K::Eq2,
            '=' => K::Eq,
            '!' if self.eat('=') => K::BangEq,
            '<' if self.eat('=') => K::LtEq,
            '<' => K::Lt,
            '>' if self.eat('=') => K::GtEq,
            '>' => K::Gt,
            ':' if self.eat('=') => K::ColonEq,
            ':' => K::Colon,
            '.' if self.peek(0) == Some('.') && self.peek(1) == Some('.') => {
                self.bump();
                self.bump();
                K::Dot3
            }
            '.' => K::Dot,
            ';' => K::Semicolon,
            ',' => K::Comma,
            '(' => K::LParen,
            ')' => K::RParen,
            '[' => K::LBracket,
            ']' => K::RBracket,
            '{' => K::LBrace,
            '}' => K::RBrace,
            '$' => K::Dollar,
            '\\' => K::Backslash,
            '#' if self.peek(0) == Some('[') => K::Pound,
            '#' => {
                self.eat_while(|c| c != '\n' && c != '\r');
                K::Comment
            }
            _ => K::ErrorToken,
        }
    }

    /// `with_eq` if an `=` follows, which is taken; otherwise `alone`.
    fn then_eq(&mut self, alone: SyntaxKind, with_eq: SyntaxKind) -> SyntaxKind {
        if self.eat('=') { with_eq } else { alone }
    }

    /// A number whose first digit, `first`, has been taken.
    fn number(&mut self, first: char) -> SyntaxKind {
        let is_digit_or_underscore = |c: char| c.is_ascii_digit() || c == '_';
        let is_radix_letter =
            |c: Option<char>| matches!(c, Some('x' | 'o' | 'b' | 'X' | 'O' | 'B'));

        // A radix prefix: everything alphanumeric after it is the number.
        if first == '0' && is_radix_letter(self.peek(0)) {
            self.eat_while(|c| c.is_ascii_alphanumeric() || c == '_');
            return SyntaxKind::IntNumber;
        }

        let mut is_float = false;
        self.eat_while(is_digit_or_underscore);

        // A fraction needs a digit after the point, so that `1.` and `1..2`
        // leave the point for whatever follows.
        if self.peek(0) == Some('.') && self.peek(1).is_some_and(|c| c.is_ascii_digit()) {
            self.bump();
            self.eat_while(is_digit_or_underscore);
            is_float = true;
        }

        // An exponent needs a digit after the `e` and any sign.
        if matches!(self.peek(0), Some('e' | 'E')) {
            let digit_at = if matches!(self.peek(1), Some('+' | '-')) {
                2
            } else {
                1
            };
            if self.peek(digit_at).is_some_and(|c| c.is_ascii_digit()) {
                for _ in 0..digit_at {
                    self.bump();
                }
                self.eat_while(is_digit_or_underscore);
                is_float = true;
            }
        }

        // Anything alphanumeric left is a malformed suffix, kept in the token.
        self.eat_while(|c| c.is_ascii_alphanumeric() || c == '_');

        if is_float {
            SyntaxKind::FloatNumber
        } else {
            SyntaxKind::IntNumber
        }
    }

    /// A word whose first character has been taken.
    ///
    /// After its first character, a word can contain `-` and `+`, so that
    /// names such as `zlib-ng-devel` and `build-essentials-c++` need no
    /// quoting. That is why binary operators need spaces around them: `a-b`
    /// is a name, and `a - b` a subtraction.
    fn word(&mut self) -> SyntaxKind {
        let start = self.pos - 1;
        self.eat_while(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '+'));
        match &self.text[start..self.pos] {
            "true" => SyntaxKind::TrueKw,
            "false" => SyntaxKind::FalseKw,
            "and" => SyntaxKind::AndKw,
            "or" => SyntaxKind::OrKw,
            "not" => SyntaxKind::NotKw,
            "let" => SyntaxKind::LetKw,
            "mut" => SyntaxKind::MutKw,
            _ => SyntaxKind::Ident,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(text: &str) -> Vec<(SyntaxKind, &str)> {
        let mut offset = 0;
        lex(text)
            .into_iter()
            .map(|token| {
                let end = offset + token.len as usize;
                let piece = (token.kind, &text[offset..end]);
                offset = end;
                piece
            })
            .collect()
    }

    #[test]
    fn splits_operators_greedily() {
        use SyntaxKind as K;
        assert_eq!(
            kinds("==**!=//<=>=*/<>="),
            [
                (K::Eq2, "=="),
                (K::Star2, "**"),
                (K::BangEq, "!="),
                (K::Slash2, "//"),
                (K::LtEq, "<="),
                (K::GtEq, ">="),
                (K::Star, "*"),
                (K::Slash, "/"),
                (K::Lt, "<"),
                (K::GtEq, ">="),
            ]
        );
        assert_eq!(kinds("//=="), [(K::Slash2Eq, "//="), (K::Eq, "=")]);
    }

    #[test]
    fn numbers_take_their_whole_form() {
        use SyntaxKind as K;
        assert_eq!(kinds("1_000"), [(K::IntNumber, "1_000")]);
        assert_eq!(kinds("0xff_FF"), [(K::IntNumber, "0xff_FF")]);
        assert_eq!(kinds("1.5"), [(K::FloatNumber, "1.5")]);
        assert_eq!(kinds("1e5"), [(K::FloatNumber, "1e5")]);
        assert_eq!(kinds("1.5E-3"), [(K::FloatNumber, "1.5E-3")]);
        assert_eq!(kinds("1foo"), [(K::IntNumber, "1foo")]);
        assert_eq!(kinds("1.5x"), [(K::FloatNumber, "1.5x")]);
    }

    #[test]
    fn a_point_or_exponent_without_digits_is_not_taken() {
        use SyntaxKind as K;
        assert_eq!(kinds("1."), [(K::IntNumber, "1"), (K::Dot, ".")]);
        assert_eq!(
            kinds("1..2"),
            [
                (K::IntNumber, "1"),
                (K::Dot, "."),
                (K::Dot, "."),
                (K::IntNumber, "2")
            ]
        );
        assert_eq!(kinds("1e+"), [(K::IntNumber, "1e"), (K::Plus, "+")]);
        assert_eq!(
            kinds("1.5.3"),
            [(K::FloatNumber, "1.5"), (K::Dot, "."), (K::IntNumber, "3")]
        );
    }

    #[test]
    fn unknown_characters_are_tokens_of_their_own() {
        use SyntaxKind as K;
        assert_eq!(
            kinds("1é~"),
            [
                (K::IntNumber, "1"),
                (K::ErrorToken, "é"),
                (K::ErrorToken, "~")
            ]
        );
    }

    #[test]
    fn assignment_operators() {
        use SyntaxKind as K;
        assert_eq!(
            kinds(":= : += -= *= **= /= //= %="),
            [
                (K::ColonEq, ":="),
                (K::Whitespace, " "),
                (K::Colon, ":"),
                (K::Whitespace, " "),
                (K::PlusEq, "+="),
                (K::Whitespace, " "),
                (K::MinusEq, "-="),
                (K::Whitespace, " "),
                (K::StarEq, "*="),
                (K::Whitespace, " "),
                (K::Star2Eq, "**="),
                (K::Whitespace, " "),
                (K::SlashEq, "/="),
                (K::Whitespace, " "),
                (K::Slash2Eq, "//="),
                (K::Whitespace, " "),
                (K::PercentEq, "%="),
            ]
        );
        // A name can end in `+`, so this is the name `x+` and `=`, which the
        // parser reports for want of a space.
        assert_eq!(kinds("x+="), [(K::Ident, "x+"), (K::Eq, "=")]);
    }

    #[test]
    fn punctuation() {
        use SyntaxKind as K;
        assert_eq!(
            kinds("{...a.b;,}$\\"),
            [
                (K::LBrace, "{"),
                (K::Dot3, "..."),
                (K::Ident, "a"),
                (K::Dot, "."),
                (K::Ident, "b"),
                (K::Semicolon, ";"),
                (K::Comma, ","),
                (K::RBrace, "}"),
                (K::Dollar, "$"),
                (K::Backslash, "\\"),
            ]
        );
        assert_eq!(kinds(".."), [(K::Dot, "."), (K::Dot, ".")]);
    }

    #[test]
    fn names_in_backticks() {
        use SyntaxKind as K;
        assert_eq!(
            kinds("`rust-1.83`.x"),
            [
                (K::QuotedIdent, "`rust-1.83`"),
                (K::Dot, "."),
                (K::Ident, "x")
            ]
        );
        // An unclosed name stops at the end of the line.
        assert_eq!(
            kinds("`abc\nx"),
            [
                (K::QuotedIdent, "`abc"),
                (K::Whitespace, "\n"),
                (K::Ident, "x")
            ]
        );
        assert_eq!(kinds("``"), [(K::QuotedIdent, "``")]);
    }

    #[test]
    fn comments_run_to_the_end_of_the_line_but_pound_bracket_is_a_property() {
        use SyntaxKind as K;
        assert_eq!(
            kinds("1 # one\n#[x]"),
            [
                (K::IntNumber, "1"),
                (K::Whitespace, " "),
                (K::Comment, "# one"),
                (K::Whitespace, "\n"),
                (K::Pound, "#"),
                (K::LBracket, "["),
                (K::Ident, "x"),
                (K::RBracket, "]"),
            ]
        );
        assert_eq!(
            kinds("# [not a property]"),
            [(K::Comment, "# [not a property]")]
        );
    }

    #[test]
    fn names_can_contain_hyphens_and_pluses() {
        use SyntaxKind as K;
        assert_eq!(
            kinds("llvm-18 c++ a-b+c -x"),
            [
                (K::Ident, "llvm-18"),
                (K::Whitespace, " "),
                (K::Ident, "c++"),
                (K::Whitespace, " "),
                (K::Ident, "a-b+c"),
                (K::Whitespace, " "),
                (K::Minus, "-"),
                (K::Ident, "x"),
            ]
        );
        // Numbers cannot start names, so these are operators, which the
        // parser reports for want of spaces.
        assert_eq!(
            kinds("1-2"),
            [(K::IntNumber, "1"), (K::Minus, "-"), (K::IntNumber, "2")]
        );
    }

    #[test]
    fn keywords_and_names() {
        use SyntaxKind as K;
        assert_eq!(
            kinds("true false truest let mut let-x"),
            [
                (K::TrueKw, "true"),
                (K::Whitespace, " "),
                (K::FalseKw, "false"),
                (K::Whitespace, " "),
                (K::Ident, "truest"),
                (K::Whitespace, " "),
                (K::LetKw, "let"),
                (K::Whitespace, " "),
                (K::MutKw, "mut"),
                (K::Whitespace, " "),
                (K::Ident, "let-x"),
            ]
        );
    }
}
