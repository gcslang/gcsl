//! The kinds of token and node in a syntax tree.

/// Defines [`SyntaxKind`] and [`ALL`] from one list, so that the two cannot
/// disagree.
macro_rules! kinds {
    ($($(#[$meta:meta])* $kind:ident,)*) => {
        /// The kind of a token or node.
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
        #[repr(u16)]
        #[allow(missing_docs, reason = "each kind is named for what it is")]
        pub enum SyntaxKind {
            $($(#[$meta])* $kind,)*
        }

        /// Every kind, indexed by discriminant.
        const ALL: &[SyntaxKind] = &[$(SyntaxKind::$kind,)*];
    };
}

kinds! {
    // Trivia.
    Whitespace,
    /// `#` to the end of the line, unless the `#` starts `#[`.
    Comment,
    /// A `\` that continues a statement onto the next line.
    Backslash,

    // Literals and words.
    IntNumber,
    FloatNumber,
    TrueKw,
    FalseKw,
    AndKw,
    OrKw,
    NotKw,
    LetKw,
    MutKw,
    Ident,
    /// A name in backticks, such as `` `rust-1.83` ``.
    QuotedIdent,

    // Punctuation.
    Plus,
    Minus,
    Star,
    Star2,
    Slash,
    Slash2,
    Percent,
    Eq,
    Eq2,
    BangEq,
    Lt,
    LtEq,
    Gt,
    GtEq,
    ColonEq,
    PlusEq,
    MinusEq,
    StarEq,
    Star2Eq,
    SlashEq,
    Slash2Eq,
    PercentEq,
    Dot,
    Dot3,
    Colon,
    Semicolon,
    Comma,
    LParen,
    RParen,
    LBracket,
    RBracket,
    LBrace,
    RBrace,
    /// The `#` of `#[`, which starts a property.
    Pound,
    /// `$`, reserved for computed names.
    Dollar,

    /// A character that starts no token.
    ErrorToken,

    // Nodes.
    Root,
    /// `x = 1`, `let x = 1`, `mut x: Int = 1` or `let mut x = 1`.
    Binding,
    /// `x := 1` or `x += 1`.
    Assignment,
    /// `...base`.
    Spread,
    /// An expression used as a statement.
    ExprStmt,
    /// The name a binding declares.
    Name,
    /// `: Int`.
    TypeAnnotation,
    Literal,
    /// A name used in an expression or a type.
    NameRef,
    ParenExpr,
    /// `{ … }`.
    BlockExpr,
    /// `a.b`.
    FieldExpr,
    PrefixExpr,
    BinaryExpr,
    /// One comparison, or a chain of them, such as `0 <= i < n`.
    ComparisonExpr,
    /// Source the parser could not make sense of.
    Error,

    /// The end of the input. It never appears in a tree.
    Eof,
}

impl SyntaxKind {
    /// Whether the kind is trivia: text with no meaning, such as whitespace.
    pub fn is_trivia(self) -> bool {
        matches!(
            self,
            SyntaxKind::Whitespace | SyntaxKind::Comment | SyntaxKind::Backslash
        )
    }

    /// Whether the kind is a name: plain or in backticks.
    pub fn is_name(self) -> bool {
        matches!(self, SyntaxKind::Ident | SyntaxKind::QuotedIdent)
    }

    /// How diagnostics describe a token of this kind.
    pub fn describe(self) -> &'static str {
        use SyntaxKind as K;
        match self {
            K::Whitespace => "whitespace",
            K::Comment => "a comment",
            K::Backslash => "`\\`",
            K::IntNumber | K::FloatNumber => "a number",
            K::TrueKw => "`true`",
            K::FalseKw => "`false`",
            K::AndKw => "`and`",
            K::OrKw => "`or`",
            K::NotKw => "`not`",
            K::LetKw => "`let`",
            K::MutKw => "`mut`",
            K::Ident | K::QuotedIdent => "a name",
            K::Plus => "`+`",
            K::Minus => "`-`",
            K::Star => "`*`",
            K::Star2 => "`**`",
            K::Slash => "`/`",
            K::Slash2 => "`//`",
            K::Percent => "`%`",
            K::Eq => "`=`",
            K::Eq2 => "`==`",
            K::BangEq => "`!=`",
            K::Lt => "`<`",
            K::LtEq => "`<=`",
            K::Gt => "`>`",
            K::GtEq => "`>=`",
            K::ColonEq => "`:=`",
            K::PlusEq => "`+=`",
            K::MinusEq => "`-=`",
            K::StarEq => "`*=`",
            K::Star2Eq => "`**=`",
            K::SlashEq => "`/=`",
            K::Slash2Eq => "`//=`",
            K::PercentEq => "`%=`",
            K::Dot => "`.`",
            K::Dot3 => "`...`",
            K::Colon => "`:`",
            K::Semicolon => "`;`",
            K::Comma => "`,`",
            K::LParen => "`(`",
            K::RParen => "`)`",
            K::LBracket => "`[`",
            K::RBracket => "`]`",
            K::LBrace => "`{`",
            K::RBrace => "`}`",
            K::Pound => "`#[`",
            K::Dollar => "`$`",
            K::ErrorToken => "an unknown character",
            K::Eof => "the end of the input",
            K::Root
            | K::Binding
            | K::Assignment
            | K::Spread
            | K::ExprStmt
            | K::Name
            | K::TypeAnnotation
            | K::Literal
            | K::NameRef
            | K::ParenExpr
            | K::BlockExpr
            | K::FieldExpr
            | K::PrefixExpr
            | K::BinaryExpr
            | K::ComparisonExpr
            | K::Error => "an expression",
        }
    }

    fn from_raw(raw: u16) -> SyntaxKind {
        // Every value below `ALL.len()` is a variant, because the enum is
        // `repr(u16)` with implicit, consecutive discriminants.
        *ALL.get(raw as usize)
            .unwrap_or_else(|| panic!("no syntax kind {raw}"))
    }
}

/// GCSL 2 as a rowan language.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Lang {}

impl rowan::Language for Lang {
    type Kind = SyntaxKind;

    fn kind_from_raw(raw: rowan::SyntaxKind) -> SyntaxKind {
        SyntaxKind::from_raw(raw.0)
    }

    fn kind_to_raw(kind: SyntaxKind) -> rowan::SyntaxKind {
        rowan::SyntaxKind(kind as u16)
    }
}

/// A node of a syntax tree.
pub type SyntaxNode = rowan::SyntaxNode<Lang>;
/// A token of a syntax tree.
pub type SyntaxToken = rowan::SyntaxToken<Lang>;
/// A node or a token.
pub type SyntaxElement = rowan::SyntaxElement<Lang>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kind_round_trips_through_its_discriminant() {
        for (index, kind) in ALL.iter().enumerate() {
            assert_eq!(*kind as usize, index);
            assert_eq!(SyntaxKind::from_raw(*kind as u16), *kind);
        }
        assert_eq!(*ALL.last().unwrap(), SyntaxKind::Eof);
    }
}
