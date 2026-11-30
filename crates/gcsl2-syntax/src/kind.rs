//! The kinds of token and node in a syntax tree.

/// The kind of a token or node.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
#[repr(u16)]
#[allow(missing_docs, reason = "each kind is named for what it is")]
pub enum SyntaxKind {
    // Trivia.
    Whitespace,
    /// `#` to the end of the line, unless the `#` starts `#[`.
    Comment,

    // Literals and words.
    IntNumber,
    FloatNumber,
    TrueKw,
    FalseKw,
    AndKw,
    OrKw,
    NotKw,
    Ident,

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
    Dot,
    LParen,
    RParen,
    LBracket,
    RBracket,
    /// The `#` of `#[`, which starts a property.
    Pound,

    /// A character that starts no token.
    ErrorToken,

    // Nodes.
    Root,
    Literal,
    ParenExpr,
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
        matches!(self, SyntaxKind::Whitespace | SyntaxKind::Comment)
    }

    /// How diagnostics describe a token of this kind.
    pub fn describe(self) -> &'static str {
        use SyntaxKind as K;
        match self {
            K::Whitespace => "whitespace",
            K::Comment => "a comment",
            K::IntNumber | K::FloatNumber => "a number",
            K::TrueKw => "`true`",
            K::FalseKw => "`false`",
            K::AndKw => "`and`",
            K::OrKw => "`or`",
            K::NotKw => "`not`",
            K::Ident => "a name",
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
            K::Dot => "`.`",
            K::LParen => "`(`",
            K::RParen => "`)`",
            K::LBracket => "`[`",
            K::RBracket => "`]`",
            K::Pound => "`#[`",
            K::ErrorToken => "an unknown character",
            K::Eof => "the end of the input",
            K::Root
            | K::Literal
            | K::ParenExpr
            | K::PrefixExpr
            | K::BinaryExpr
            | K::ComparisonExpr
            | K::Error => "an expression",
        }
    }

    const LAST: SyntaxKind = SyntaxKind::Eof;

    fn from_raw(raw: u16) -> SyntaxKind {
        assert!(raw <= SyntaxKind::LAST as u16, "no syntax kind {raw}");
        // Every value up to `LAST` is a variant, because the enum is
        // `repr(u16)` with implicit, consecutive discriminants.
        ALL[raw as usize]
    }
}

/// Every kind, indexed by discriminant.
const ALL: [SyntaxKind; SyntaxKind::LAST as usize + 1] = {
    use SyntaxKind as K;
    [
        K::Whitespace,
        K::Comment,
        K::IntNumber,
        K::FloatNumber,
        K::TrueKw,
        K::FalseKw,
        K::AndKw,
        K::OrKw,
        K::NotKw,
        K::Ident,
        K::Plus,
        K::Minus,
        K::Star,
        K::Star2,
        K::Slash,
        K::Slash2,
        K::Percent,
        K::Eq,
        K::Eq2,
        K::BangEq,
        K::Lt,
        K::LtEq,
        K::Gt,
        K::GtEq,
        K::Dot,
        K::LParen,
        K::RParen,
        K::LBracket,
        K::RBracket,
        K::Pound,
        K::ErrorToken,
        K::Root,
        K::Literal,
        K::ParenExpr,
        K::PrefixExpr,
        K::BinaryExpr,
        K::ComparisonExpr,
        K::Error,
        K::Eof,
    ]
};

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
    }
}
