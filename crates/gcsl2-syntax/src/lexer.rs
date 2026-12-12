//! Splitting source text into tokens.
//!
//! The lexer never fails. Every byte of the input belongs to exactly one
//! token, and a character that starts no token becomes an
//! [`SyntaxKind::ErrorToken`] for the parser to report. Number tokens are
//! split loosely, taking any letters and digits that follow, so that `1foo`
//! is one malformed number, not a number followed by a name; their exact
//! form is checked by [`crate::literal`].
//!
//! # Strings
//!
//! A string is lexed as several tokens: the quotes that open it, the text
//! inside, and the quotes that close it, with a name before the opening
//! quotes if it is tagged. A string opens with one quote or with three or
//! more, and closes with as many; inside a string opened with three or
//! more, a shorter run of quotes is text. Two quotes on their own are an
//! empty string.
//!
//! An interpolation, `{expression}`, is lexed as [`SyntaxKind::InterpOpen`],
//! the expression's own tokens, and [`SyntaxKind::InterpClose`], so the
//! lexer keeps a stack of what it is inside: code, or a string's text. The
//! text of a string is kept as written, escapes and all. The parser checks
//! it, and [`crate::literal`] works out its value. A raw string, tagged
//! `r`, has no escapes and no interpolations, so its text runs to the
//! closing quotes.
//!
//! # Strings never closed
//!
//! A string can span lines, so one that is never closed would run to the
//! end of the input, and take the rest of the file as its text. So if a
//! string is open when the input ends, the lexer lexes the input again,
//! ending one string at the end of the line it opens on, as if closed
//! there, and lexing what follows as what it is inside.
//!
//! Which string to end is a guess, since quotes pair up wherever they are:
//! a quote left open in the middle of a file closes at the next quote, and
//! the strings after it are taken as code and the code as strings, so
//! that the string left open at the end is far from the quote left open.
//! The lexer first tries the first string, opened with one quote, whose
//! text spans a line break: a quote left open is most often on the line
//! of that string. If that leaves every string closed, and no other
//! string opened with one quote spanning a line break, the guess stands.
//! Otherwise it ends the string left open at the end of the input. The
//! input is lexed three times at most, and only if a string is never
//! closed, so input whose strings are all closed lexes as it would with
//! none of this.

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
    let (tokens, ends) = lex_ending(text, None);
    let Some(unclosed) = ends.unclosed else {
        return tokens;
    };
    if let Some(spanning) = ends.spanning.filter(|&spanning| spanning != unclosed) {
        // The string ended no longer spans a line break, so any that does
        // was another.
        let (tokens, ends) = lex_ending(text, Some(spanning));
        if ends.unclosed.is_none() && ends.spanning.is_none() {
            return tokens;
        }
    }
    lex_ending(text, Some(unclosed)).0
}

/// What lexing found of the strings in the input, each by the offset of
/// its opening quotes.
#[derive(Default)]
struct Strings {
    /// The first string left open at the end of the input, if any.
    unclosed: Option<usize>,
    /// The first string opened with one quote whose text spans a line
    /// break, if any.
    spanning: Option<usize>,
}

/// Splits `text` into tokens, ending the string that opens at `ending`, if
/// given, at the end of its line.
fn lex_ending(text: &str, ending: Option<usize>) -> (Vec<Token>, Strings) {
    // Where the string to end ends, if its line does.
    let cut = ending.and_then(|opened| {
        text[opened..]
            .find(['\n', '\r'])
            .map(|at| (opened, opened + at))
    });
    let mut lexer = Lexer {
        // Lexing stops where the string ends, and goes on after it with
        // the whole text.
        text: cut.map_or(text, |(_, at)| &text[..at]),
        pos: 0,
        modes: vec![Mode::Code { braces: 0 }],
        string_mode: StringMode::default(),
        spanning: None,
    };
    let mut tokens = Vec::new();
    while lexer.pos < text.len() {
        if lexer.pos == lexer.text.len() {
            // The end of the line of the string to end: what it was inside
            // goes on.
            let opened = cut.map(|(opened, _)| opened);
            if let Some(at) = lexer.modes.iter().position(
                |mode| matches!(mode, Mode::Text { opened: at, .. } if Some(*at) == opened),
            ) {
                lexer.modes.truncate(at);
            }
            lexer.text = text;
            continue;
        }
        let start = lexer.pos;
        let kind = match *lexer.modes.last().expect("the lexer is always in a mode") {
            Mode::Code { .. } => lexer.token(),
            Mode::Text {
                quotes,
                mode,
                opened,
            } => lexer.string_token(quotes, mode, opened),
        };
        let len = u32::try_from(lexer.pos - start).expect("checked above");
        tokens.push(Token { kind, len });
    }
    let unclosed = lexer.modes.iter().find_map(|mode| match mode {
        Mode::Text { opened, .. } => Some(*opened),
        Mode::Code { .. } => None,
    });
    let strings = Strings {
        unclosed,
        spanning: lexer.spanning,
    };
    (tokens, strings)
}

/// What the lexer is inside.
#[derive(Clone, Copy, Default, PartialEq)]
enum StringMode {
    #[default]
    Normal,
    Raw,
    Regex,
}

#[derive(Clone, Copy)]
enum Mode {
    /// Code: the file itself, or an interpolation. `braces` counts the
    /// braces opened in it and not yet closed, so that the `}` that closes
    /// an interpolation can be told from one that closes a block.
    Code { braces: u32 },
    /// The text of a string opened with `quotes` quotes, at offset
    /// `opened`.
    Text {
        quotes: usize,
        mode: StringMode,
        opened: usize,
    },
}

/// Whether the whole text is one identifier. Formatting names is common
/// enough to avoid allocating a lexer stack and a token vector for each.
pub(crate) fn is_plain(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(word_start)
        && chars.all(word_tail)
        && word_kind(name) == SyntaxKind::Ident
}

fn word_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_'
}

fn word_tail(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '+')
}

fn word_kind(word: &str) -> SyntaxKind {
    use SyntaxKind as K;
    match word {
        "true" => K::TrueKw,
        "false" => K::FalseKw,
        "and" => K::AndKw,
        "or" => K::OrKw,
        "not" => K::NotKw,
        "let" => K::LetKw,
        "mut" => K::MutKw,
        "if" => K::IfKw,
        "else" => K::ElseKw,
        "for" => K::ForKw,
        "in" => K::InKw,
        "while" => K::WhileKw,
        "match" => K::MatchKw,
        "break" => K::BreakKw,
        "continue" => K::ContinueKw,
        "is" => K::IsKw,
        "none" => K::NoneKw,
        "fn" => K::FnKw,
        "return" => K::ReturnKw,
        "this" => K::ThisKw,
        "typeof" => K::TypeofKw,
        "try" => K::TryKw,
        "catch" => K::CatchKw,
        "throw" => K::ThrowKw,
        "abort" => K::AbortKw,
        "assert" => K::AssertKw,
        _ => K::Ident,
    }
}

struct Lexer<'t> {
    text: &'t str,
    pos: usize,
    /// What the lexer is inside, innermost last.
    modes: Vec<Mode>,
    /// The most recent tag determines how the next string handles braces.
    string_mode: StringMode,
    /// The first string opened with one quote whose text spans a line
    /// break, by the offset of its quote, if one has been lexed.
    spanning: Option<usize>,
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
            c if word_start(c) => self.word(),
            '`' => {
                // A name in backticks runs to the closing backtick, or to the
                // end of the line if there is none, for the parser to report.
                self.eat_while(|c| c != '`' && c != '\n' && c != '\r');
                self.eat('`');
                K::QuotedIdent
            }
            '+' => self.then_eq(K::Plus, K::PlusEq),
            '-' if self.eat('>') => K::Arrow,
            '-' => self.then_eq(K::Minus, K::MinusEq),
            '*' if self.eat('*') => self.then_eq(K::Star2, K::Star2Eq),
            '*' => self.then_eq(K::Star, K::StarEq),
            '/' if self.eat('/') => self.then_eq(K::Slash2, K::Slash2Eq),
            '/' => self.then_eq(K::Slash, K::SlashEq),
            '%' => self.then_eq(K::Percent, K::PercentEq),
            '=' if self.eat('=') => K::Eq2,
            '=' if self.eat('>') => K::FatArrow,
            '=' => K::Eq,
            '|' => K::Pipe,
            '?' if self.eat('?') => K::Question2,
            // `?..` is `?` then a range, not `?.` then a stray `.`.
            '?' if self.peek(0) == Some('.') && self.peek(1) != Some('.') => {
                self.bump();
                K::QuestionDot
            }
            '?' => K::Question,
            '"' => self.open_string(),
            '!' if self.eat('=') => K::BangEq,
            '<' if self.eat('=') => K::LtEq,
            '<' => K::Lt,
            '>' if self.eat('=') => K::GtEq,
            '>' => K::Gt,
            ':' if self.eat('=') => K::ColonEq,
            ':' if self.eat(':') => K::ColonColon,
            ':' => K::Colon,
            '.' if self.peek(0) == Some('.') && self.peek(1) == Some('.') => {
                self.bump();
                self.bump();
                K::Dot3
            }
            '.' if self.eat('.') => self.then_eq(K::Dot2, K::Dot2Eq),
            '.' => K::Dot,
            ';' => K::Semicolon,
            ',' => K::Comma,
            '(' => K::LParen,
            ')' => K::RParen,
            '[' => K::LBracket,
            ']' => K::RBracket,
            '{' => {
                if let Some(Mode::Code { braces }) = self.modes.last_mut() {
                    *braces += 1;
                }
                K::LBrace
            }
            '}' => {
                let in_interpolation = self.modes.len() > 1;
                match self.modes.last_mut() {
                    Some(Mode::Code { braces }) if *braces > 0 => {
                        *braces -= 1;
                        K::RBrace
                    }
                    // The `}` that ends an interpolation, if this code is one.
                    _ if in_interpolation => {
                        self.modes.pop();
                        K::InterpClose
                    }
                    _ => K::RBrace,
                }
            }
            '$' => K::Dollar,
            '@' => K::At,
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
    ///
    /// A name directly before a quote is a string's tag.
    fn word(&mut self) -> SyntaxKind {
        use SyntaxKind as K;
        let start = self.pos - 1;
        self.eat_while(word_tail);
        let kind = word_kind(&self.text[start..self.pos]);
        if kind == K::Ident && self.peek(0) == Some('"') {
            self.string_mode = match &self.text[start..self.pos] {
                "r" => StringMode::Raw,
                "re" => StringMode::Regex,
                _ => StringMode::Normal,
            };
            return K::StringTag;
        }
        kind
    }

    /// Opens a string whose first quote has been taken. A string opens with
    /// one quote or with three or more; two are an empty string, whose
    /// second quote closes it.
    fn open_string(&mut self) -> SyntaxKind {
        let opened = self.pos - 1;
        let mut quotes = 1;
        while self.peek(0) == Some('"') {
            self.bump();
            quotes += 1;
        }
        if quotes == 2 {
            // Give back the second quote, which closes the string.
            self.pos -= 1;
            quotes = 1;
        }
        self.modes.push(Mode::Text {
            quotes,
            mode: std::mem::take(&mut self.string_mode),
            opened,
        });
        SyntaxKind::StringOpen
    }

    /// The next token of the text of a string opened with `quotes` quotes,
    /// at offset `opened`.
    fn string_token(&mut self, quotes: usize, mode: StringMode, opened: usize) -> SyntaxKind {
        let raw = mode == StringMode::Raw;
        let start = self.pos;
        loop {
            match self.peek(0) {
                None => break,
                Some('"') => {
                    let run = self.text[self.pos..]
                        .bytes()
                        .take_while(|&b| b == b'"')
                        .count();
                    if quotes == 1 || run >= quotes {
                        break;
                    }
                    self.pos += run;
                }
                // Counts in patterns, e.g. {2,4}, belong to the regex.
                Some('{')
                    if mode == StringMode::Regex
                        && self.peek(1).is_some_and(|c| c.is_ascii_digit()) =>
                {
                    self.pos += 1
                }
                Some('{') if !raw => {
                    if self.peek(1) != Some('{') {
                        break;
                    }
                    self.pos += 2;
                }
                Some('}') if !raw && self.peek(1) == Some('}') => self.pos += 2,
                Some('\\') if !raw => {
                    // An escape: the character after the `\` is part of it,
                    // so that `\"` and `\{` never end the text, and so are
                    // the braces of `\u{…}`.
                    self.bump();
                    if self.peek(0).is_some() {
                        let escape = self.bump();
                        // Braced regex escapes include \p{Letter}, \x{FF}
                        // and \b{start}. Leave their contents untouched.
                        // Other braces following \b can interpolate a word.
                        let pattern_escape = mode == StringMode::Regex
                            && match escape {
                                'p' | 'P' | 'x' | 'U' => true,
                                'b' => ["{start}", "{end}", "{start-half}", "{end-half}"]
                                    .iter()
                                    .any(|name| self.text[self.pos..].starts_with(name)),
                                _ => false,
                            };
                        if !(escape == 'u' || pattern_escape) || !self.eat('{') {
                            continue;
                        }
                        self.eat_while(|c| !matches!(c, '}' | '"' | '\n' | '\r'));
                        self.eat('}');
                    }
                }
                Some(_) => {
                    self.bump();
                }
            }
        }
        if self.pos > start {
            if quotes == 1
                && self.spanning.is_none()
                && self.text[start..self.pos].contains(['\n', '\r'])
            {
                self.spanning = Some(opened);
            }
            return SyntaxKind::StringContent;
        }
        if self.peek(0) == Some('{') {
            self.bump();
            self.modes.push(Mode::Code { braces: 0 });
            return SyntaxKind::InterpOpen;
        }
        // A closing run: the delimiter's quotes, and any more after them,
        // which the parser reports.
        let run = self.text[self.pos..]
            .bytes()
            .take_while(|&b| b == b'"')
            .count();
        self.pos += if quotes == 1 { 1 } else { run };
        self.modes.pop();
        SyntaxKind::StringClose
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
            [(K::IntNumber, "1"), (K::Dot2, ".."), (K::IntNumber, "2")]
        );
        assert_eq!(
            kinds("1..=2"),
            [(K::IntNumber, "1"), (K::Dot2Eq, "..="), (K::IntNumber, "2")]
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
        assert_eq!(kinds(".."), [(K::Dot2, "..")]);
        assert_eq!(kinds("|=>"), [(K::Pipe, "|"), (K::FatArrow, "=>")]);
        assert_eq!(kinds(")->"), [(K::RParen, ")"), (K::Arrow, "->")]);
        assert_eq!(
            kinds("a?.b??c?"),
            [
                (K::Ident, "a"),
                (K::QuestionDot, "?."),
                (K::Ident, "b"),
                (K::Question2, "??"),
                (K::Ident, "c"),
                (K::Question, "?"),
            ]
        );
        // A name can contain `-`, so `a->` is the name `a-` and `>`.
        assert_eq!(kinds("a->"), [(K::Ident, "a-"), (K::Gt, ">")]);
    }

    #[test]
    fn type_words() {
        use SyntaxKind as K;
        // Only `typeof` is a keyword: `type`, `distinct` and `enum` are
        // names the parser reads as words where a declaration needs them.
        assert_eq!(
            kinds("typeof type A::B"),
            [
                (K::TypeofKw, "typeof"),
                (K::Whitespace, " "),
                (K::Ident, "type"),
                (K::Whitespace, " "),
                (K::Ident, "A"),
                (K::ColonColon, "::"),
                (K::Ident, "B"),
            ]
        );
        assert_eq!(
            kinds("a: :="),
            [
                (K::Ident, "a"),
                (K::Colon, ":"),
                (K::Whitespace, " "),
                (K::ColonEq, ":=")
            ]
        );
    }

    #[test]
    fn definition_keywords() {
        use SyntaxKind as K;
        assert_eq!(
            kinds("fn return this fns"),
            [
                (K::FnKw, "fn"),
                (K::Whitespace, " "),
                (K::ReturnKw, "return"),
                (K::Whitespace, " "),
                (K::ThisKw, "this"),
                (K::Whitespace, " "),
                (K::Ident, "fns"),
            ]
        );
    }

    #[test]
    fn failure_keywords() {
        use SyntaxKind as K;
        assert_eq!(
            kinds("try catch throw assert from throws"),
            [
                (K::TryKw, "try"),
                (K::Whitespace, " "),
                (K::CatchKw, "catch"),
                (K::Whitespace, " "),
                (K::ThrowKw, "throw"),
                (K::Whitespace, " "),
                (K::AssertKw, "assert"),
                (K::Whitespace, " "),
                (K::Ident, "from"),
                (K::Whitespace, " "),
                (K::Ident, "throws"),
            ]
        );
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

    #[test]
    fn strings_are_split_into_quotes_and_text() {
        use SyntaxKind as K;
        assert_eq!(
            kinds(r#""a b" 1"#),
            [
                (K::StringOpen, "\""),
                (K::StringContent, "a b"),
                (K::StringClose, "\""),
                (K::Whitespace, " "),
                (K::IntNumber, "1"),
            ]
        );
        // Two quotes are an empty string.
        assert_eq!(
            kinds(r#""""#),
            [(K::StringOpen, "\""), (K::StringClose, "\"")]
        );
        // An escaped quote is text.
        assert_eq!(
            kinds(r#""a\"b""#),
            [
                (K::StringOpen, "\""),
                (K::StringContent, r#"a\"b"#),
                (K::StringClose, "\""),
            ]
        );
    }

    #[test]
    fn longer_delimiters_hold_shorter_runs_of_quotes() {
        use SyntaxKind as K;
        assert_eq!(
            kinds(r#""""say "hi" """"#),
            [
                (K::StringOpen, r#"""""#),
                (K::StringContent, r#"say "hi" "#),
                (K::StringClose, r#"""""#),
            ]
        );
        // A run longer than the delimiter closes the string, and the parser
        // reports it.
        assert_eq!(
            kinds(r#""""a"""""#),
            [
                (K::StringOpen, r#"""""#),
                (K::StringContent, "a"),
                (K::StringClose, r#""""""#),
            ]
        );
    }

    #[test]
    fn interpolations_are_code() {
        use SyntaxKind as K;
        assert_eq!(
            kinds(r#""a{ {x}.y }b{{c}}""#),
            [
                (K::StringOpen, "\""),
                (K::StringContent, "a"),
                (K::InterpOpen, "{"),
                (K::Whitespace, " "),
                (K::LBrace, "{"),
                (K::Ident, "x"),
                (K::RBrace, "}"),
                (K::Dot, "."),
                (K::Ident, "y"),
                (K::Whitespace, " "),
                (K::InterpClose, "}"),
                (K::StringContent, "b{{c}}"),
                (K::StringClose, "\""),
            ]
        );
        // A string inside an interpolation.
        assert_eq!(
            kinds(r#""{"}"}""#),
            [
                (K::StringOpen, "\""),
                (K::InterpOpen, "{"),
                (K::StringOpen, "\""),
                (K::StringContent, "}"),
                (K::StringClose, "\""),
                (K::InterpClose, "}"),
                (K::StringClose, "\""),
            ]
        );
    }

    #[test]
    fn a_name_before_a_quote_is_a_tag() {
        use SyntaxKind as K;
        assert_eq!(
            kinds(r#"r"a\{b}" sh"{c}""#),
            [
                (K::StringTag, "r"),
                (K::StringOpen, "\""),
                (K::StringContent, r"a\{b}"),
                (K::StringClose, "\""),
                (K::Whitespace, " "),
                (K::StringTag, "sh"),
                (K::StringOpen, "\""),
                (K::InterpOpen, "{"),
                (K::Ident, "c"),
                (K::InterpClose, "}"),
                (K::StringClose, "\""),
            ]
        );
        // A raw string's text runs to the first quote.
        assert_eq!(
            kinds(r#"r"a\"b"#),
            [
                (K::StringTag, "r"),
                (K::StringOpen, "\""),
                (K::StringContent, r"a\"),
                (K::StringClose, "\""),
                (K::Ident, "b"),
            ]
        );
        // A keyword is never a tag.
        assert_eq!(
            kinds(r#"not"a""#),
            [
                (K::NotKw, "not"),
                (K::StringOpen, "\""),
                (K::StringContent, "a"),
                (K::StringClose, "\""),
            ]
        );
    }

    #[test]
    fn a_string_never_closed_ends_with_its_line() {
        use SyntaxKind as K;
        assert_eq!(
            kinds("\"ab\nc"),
            [
                (K::StringOpen, "\""),
                (K::StringContent, "ab"),
                (K::Whitespace, "\n"),
                (K::Ident, "c"),
            ]
        );
        // So does an interpolation in it.
        assert_eq!(
            kinds("\"a{x\ny"),
            [
                (K::StringOpen, "\""),
                (K::StringContent, "a"),
                (K::InterpOpen, "{"),
                (K::Ident, "x"),
                (K::Whitespace, "\n"),
                (K::Ident, "y"),
            ]
        );
    }

    #[test]
    fn a_string_never_closed_on_its_line_is_the_one_ended() {
        use SyntaxKind as K;
        // The quote left open on the first line pairs with the first quote
        // of the second, but the first line is where it is ended.
        assert_eq!(
            kinds("\"a\n\"b\""),
            [
                (K::StringOpen, "\""),
                (K::StringContent, "a"),
                (K::Whitespace, "\n"),
                (K::StringOpen, "\""),
                (K::StringContent, "b"),
                (K::StringClose, "\""),
            ]
        );
    }

    #[test]
    fn a_string_spanning_lines_before_one_never_closed_is_kept() {
        use SyntaxKind as K;
        // Ending the first string would leave another spanning a line, so
        // the string left open at the end is the one ended.
        assert_eq!(
            kinds("\"a\nb\"\n\"c\nd"),
            [
                (K::StringOpen, "\""),
                (K::StringContent, "a\nb"),
                (K::StringClose, "\""),
                (K::Whitespace, "\n"),
                (K::StringOpen, "\""),
                (K::StringContent, "c"),
                (K::Whitespace, "\n"),
                (K::Ident, "d"),
            ]
        );
    }

    #[test]
    fn control_keywords() {
        use SyntaxKind as K;
        assert_eq!(
            kinds("if else for in while match break continue is none"),
            [
                (K::IfKw, "if"),
                (K::Whitespace, " "),
                (K::ElseKw, "else"),
                (K::Whitespace, " "),
                (K::ForKw, "for"),
                (K::Whitespace, " "),
                (K::InKw, "in"),
                (K::Whitespace, " "),
                (K::WhileKw, "while"),
                (K::Whitespace, " "),
                (K::MatchKw, "match"),
                (K::Whitespace, " "),
                (K::BreakKw, "break"),
                (K::Whitespace, " "),
                (K::ContinueKw, "continue"),
                (K::Whitespace, " "),
                (K::IsKw, "is"),
                (K::Whitespace, " "),
                (K::NoneKw, "none"),
            ]
        );
    }
}
