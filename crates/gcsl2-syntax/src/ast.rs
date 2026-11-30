//! Typed views of syntax nodes.
//!
//! Each type wraps a node of one kind and reads its parts. A part can be
//! missing when the source has an error, so accessors return `Option`.

use crate::{SyntaxKind, SyntaxNode, SyntaxToken};

/// A whole parsed input.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Root(SyntaxNode);

impl Root {
    /// The root of `node`'s tree, if `node` is one.
    pub fn cast(node: SyntaxNode) -> Option<Self> {
        (node.kind() == SyntaxKind::Root).then_some(Self(node))
    }

    /// The expression the input holds.
    pub fn expr(&self) -> Option<Expr> {
        self.0.children().find_map(Expr::cast)
    }

    /// The underlying node.
    pub fn syntax(&self) -> &SyntaxNode {
        &self.0
    }
}

/// An expression.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Expr {
    /// A number or `true` or `false`.
    Literal(Literal),
    /// An expression in parentheses.
    Paren(ParenExpr),
    /// An operator before its operand.
    Prefix(PrefixExpr),
    /// An operator between two operands.
    Binary(BinaryExpr),
    /// A comparison, or a chain of them.
    Comparison(ComparisonExpr),
}

impl Expr {
    /// `node` as an expression, if it is one.
    pub fn cast(node: SyntaxNode) -> Option<Self> {
        Some(match node.kind() {
            SyntaxKind::Literal => Expr::Literal(Literal(node)),
            SyntaxKind::ParenExpr => Expr::Paren(ParenExpr(node)),
            SyntaxKind::PrefixExpr => Expr::Prefix(PrefixExpr(node)),
            SyntaxKind::BinaryExpr => Expr::Binary(BinaryExpr(node)),
            SyntaxKind::ComparisonExpr => Expr::Comparison(ComparisonExpr(node)),
            _ => return None,
        })
    }

    /// The underlying node.
    pub fn syntax(&self) -> &SyntaxNode {
        match self {
            Expr::Literal(expr) => &expr.0,
            Expr::Paren(expr) => &expr.0,
            Expr::Prefix(expr) => &expr.0,
            Expr::Binary(expr) => &expr.0,
            Expr::Comparison(expr) => &expr.0,
        }
    }
}

/// A number or `true` or `false`.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Literal(SyntaxNode);

impl Literal {
    /// The literal's token.
    ///
    /// # Panics
    ///
    /// If the parser built a literal without a token, which it never does.
    pub fn token(&self) -> SyntaxToken {
        first_token(&self.0).expect("a literal has a token")
    }
}

/// An expression in parentheses.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct ParenExpr(SyntaxNode);

impl ParenExpr {
    /// The expression inside.
    pub fn expr(&self) -> Option<Expr> {
        self.0.children().find_map(Expr::cast)
    }
}

/// A prefix operator.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum PrefixOp {
    /// `-`
    Neg,
    /// `not`
    Not,
}

/// An operator before its operand.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct PrefixExpr(SyntaxNode);

impl PrefixExpr {
    /// The operator and its token.
    pub fn op(&self) -> Option<(PrefixOp, SyntaxToken)> {
        let token = first_token(&self.0)?;
        let op = match token.kind() {
            SyntaxKind::Minus => PrefixOp::Neg,
            SyntaxKind::NotKw => PrefixOp::Not,
            _ => return None,
        };
        Some((op, token))
    }

    /// The operand.
    pub fn operand(&self) -> Option<Expr> {
        self.0.children().find_map(Expr::cast)
    }
}

/// An infix operator.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[allow(missing_docs, reason = "each operator is named for what it does")]
pub enum BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    FloorDiv,
    Rem,
    Pow,
    And,
    Or,
}

impl BinaryOp {
    fn from_kind(kind: SyntaxKind) -> Option<Self> {
        use SyntaxKind as K;
        Some(match kind {
            K::Plus => BinaryOp::Add,
            K::Minus => BinaryOp::Sub,
            K::Star => BinaryOp::Mul,
            K::Slash => BinaryOp::Div,
            K::Slash2 => BinaryOp::FloorDiv,
            K::Percent => BinaryOp::Rem,
            K::Star2 => BinaryOp::Pow,
            K::AndKw => BinaryOp::And,
            K::OrKw => BinaryOp::Or,
            _ => return None,
        })
    }

    /// The operator as it is written.
    pub fn symbol(self) -> &'static str {
        match self {
            BinaryOp::Add => "+",
            BinaryOp::Sub => "-",
            BinaryOp::Mul => "*",
            BinaryOp::Div => "/",
            BinaryOp::FloorDiv => "//",
            BinaryOp::Rem => "%",
            BinaryOp::Pow => "**",
            BinaryOp::And => "and",
            BinaryOp::Or => "or",
        }
    }
}

/// A comparison operator.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[allow(missing_docs, reason = "each operator is named for what it does")]
pub enum CompareOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

impl CompareOp {
    /// The comparison operator a token of `kind` is, if any.
    pub fn from_kind(kind: SyntaxKind) -> Option<Self> {
        use SyntaxKind as K;
        Some(match kind {
            K::Eq2 => CompareOp::Eq,
            K::BangEq => CompareOp::Ne,
            K::Lt => CompareOp::Lt,
            K::LtEq => CompareOp::Le,
            K::Gt => CompareOp::Gt,
            K::GtEq => CompareOp::Ge,
            _ => return None,
        })
    }

    /// The operator as it is written.
    pub fn symbol(self) -> &'static str {
        match self {
            CompareOp::Eq => "==",
            CompareOp::Ne => "!=",
            CompareOp::Lt => "<",
            CompareOp::Le => "<=",
            CompareOp::Gt => ">",
            CompareOp::Ge => ">=",
        }
    }

    /// Whether the operator compares for equality, not order.
    pub fn is_equality(self) -> bool {
        matches!(self, CompareOp::Eq | CompareOp::Ne)
    }

    fn ascends(self) -> bool {
        matches!(self, CompareOp::Lt | CompareOp::Le)
    }

    /// Whether `next` may follow `self` in a chain, as in `0 <= i < n`.
    /// Only orderings chain, and only when they point the same way: `a < b
    /// > c` and `a == b == c` read as more than they say.
    pub fn chains_with(self, next: CompareOp) -> bool {
        !self.is_equality() && !next.is_equality() && self.ascends() == next.ascends()
    }
}

/// A comparison, or a chain of them, such as `0 <= i < n`, which means
/// `0 <= i and i < n` with `i` computed once.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct ComparisonExpr(SyntaxNode);

impl ComparisonExpr {
    /// The values compared, in order.
    pub fn operands(&self) -> impl Iterator<Item = Expr> {
        self.0.children().filter_map(Expr::cast)
    }

    /// The operators between them, in order, with their tokens.
    pub fn operators(&self) -> impl Iterator<Item = (CompareOp, SyntaxToken)> {
        self.0
            .children_with_tokens()
            .filter_map(rowan::NodeOrToken::into_token)
            .filter_map(|token| Some((CompareOp::from_kind(token.kind())?, token)))
    }
}

/// An operator between two operands.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct BinaryExpr(SyntaxNode);

impl BinaryExpr {
    /// The operator and its token.
    pub fn op(&self) -> Option<(BinaryOp, SyntaxToken)> {
        self.0
            .children_with_tokens()
            .filter_map(rowan::NodeOrToken::into_token)
            .find_map(|token| Some((BinaryOp::from_kind(token.kind())?, token)))
    }

    /// The operand before the operator.
    pub fn lhs(&self) -> Option<Expr> {
        let op = self.op()?.1;
        self.0
            .children()
            .take_while(|node| node.text_range().end() <= op.text_range().start())
            .find_map(Expr::cast)
    }

    /// The operand after the operator.
    pub fn rhs(&self) -> Option<Expr> {
        let op = self.op()?.1;
        self.0
            .children()
            .filter(|node| node.text_range().start() >= op.text_range().end())
            .find_map(Expr::cast)
    }
}

fn first_token(node: &SyntaxNode) -> Option<SyntaxToken> {
    node.children_with_tokens()
        .filter_map(rowan::NodeOrToken::into_token)
        .find(|token| !token.kind().is_trivia())
}

macro_rules! syntax_accessors {
    ($($ty:ident),*) => {
        $(
            impl $ty {
                /// The underlying node.
                pub fn syntax(&self) -> &SyntaxNode {
                    &self.0
                }
            }
        )*
    };
}

syntax_accessors!(Literal, ParenExpr, PrefixExpr, BinaryExpr, ComparisonExpr);
