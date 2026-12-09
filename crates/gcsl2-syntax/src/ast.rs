//! Typed views of syntax nodes.
//!
//! Each type wraps a node of one kind and reads its parts. A part can be
//! missing when the source has an error, so accessors return `Option`.

use crate::name::text as name_text;
use crate::{SyntaxKind, SyntaxNode, SyntaxToken};

/// A whole parsed file: its statements.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Root(SyntaxNode);

impl Root {
    /// The root of `node`'s tree, if `node` is one.
    pub fn cast(node: SyntaxNode) -> Option<Self> {
        (node.kind() == SyntaxKind::Root).then_some(Self(node))
    }

    /// The file's statements, in order.
    pub fn statements(&self) -> impl Iterator<Item = Stmt> {
        self.0.children().filter_map(Stmt::cast)
    }
}

/// A statement.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Stmt {
    /// `x = 1`, `let x = 1`, and their `mut` forms.
    Binding(Binding),
    /// `x := 1` or `x += 1`.
    Assignment(Assignment),
    /// `...base`.
    Spread(Spread),
    /// `fn name(params) { … }`.
    FnDef(FnDef),
    /// `type Size = …`.
    TypeDecl(TypeDecl),
    /// `impl Trait for Type { … }` or `impl Type { … }`.
    Impl(ImplDecl),
    /// `import libs/helpers`, `export join from libs/helpers`, and the
    /// other forms of each.
    Import(Import),
    /// An expression used as a statement.
    Expr(ExprStmt),
    /// `defkind test<R>(name: String, body: () -> R) -> R { … }`.
    KindDef(KindDef),
    /// `test boots() { … }`: a definition written with its kind.
    KindedDef(KindedDef),
    /// `property timeout(seconds: Int)`.
    Property(PropertyDecl),
}

impl Stmt {
    /// `node` as a statement, if it is one.
    pub fn cast(node: SyntaxNode) -> Option<Self> {
        Some(match node.kind() {
            SyntaxKind::Binding => Stmt::Binding(Binding(node)),
            SyntaxKind::Assignment => Stmt::Assignment(Assignment(node)),
            SyntaxKind::Spread => Stmt::Spread(Spread(node)),
            SyntaxKind::FnDef => Stmt::FnDef(FnDef(node)),
            SyntaxKind::TypeDecl => Stmt::TypeDecl(TypeDecl(node)),
            SyntaxKind::ImplDecl => Stmt::Impl(ImplDecl(node)),
            SyntaxKind::Import => Stmt::Import(Import(node)),
            SyntaxKind::ExprStmt => Stmt::Expr(ExprStmt(node)),
            SyntaxKind::KindDef => Stmt::KindDef(KindDef(node)),
            SyntaxKind::KindedDef => Stmt::KindedDef(KindedDef(node)),
            SyntaxKind::PropertyDecl => Stmt::Property(PropertyDecl(node)),
            _ => return None,
        })
    }

    /// The underlying node.
    pub fn syntax(&self) -> &SyntaxNode {
        match self {
            Stmt::Binding(stmt) => &stmt.0,
            Stmt::Assignment(stmt) => &stmt.0,
            Stmt::Spread(stmt) => &stmt.0,
            Stmt::FnDef(stmt) => &stmt.0,
            Stmt::TypeDecl(stmt) => &stmt.0,
            Stmt::Impl(stmt) => &stmt.0,
            Stmt::Import(stmt) => &stmt.0,
            Stmt::Expr(stmt) => &stmt.0,
            Stmt::KindDef(stmt) => &stmt.0,
            Stmt::KindedDef(stmt) => &stmt.0,
            Stmt::Property(stmt) => &stmt.0,
        }
    }

    /// The properties put on it, if it is a declaration.
    pub fn properties(&self) -> impl Iterator<Item = PropertyUse> + use<> {
        properties(self.syntax())
    }
}

/// `x = 1`, `let x = 1`, `mut x: Int = 1` or `let mut x = 1`.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Binding(SyntaxNode);

impl Binding {
    /// The `let` that makes the binding a local, if there is one.
    pub fn let_token(&self) -> Option<SyntaxToken> {
        token(&self.0, SyntaxKind::LetKw)
    }

    /// The `mut` that lets the binding change, if there is one.
    pub fn mut_token(&self) -> Option<SyntaxToken> {
        token(&self.0, SyntaxKind::MutKw)
    }

    /// The name declared, unless a pattern or a key is. In a dotted
    /// declaration, it is the last name, after the [`prefix`](Self::prefix).
    pub fn name(&self) -> Option<Name> {
        self.0.children().find_map(Name::cast)
    }

    /// The names before the name declared, in a dotted declaration such as
    /// `dev.peios.installerd = …`.
    pub fn prefix(&self) -> Option<DottedPrefix> {
        self.0.children().find_map(DottedPrefix::cast)
    }

    /// The key of the field declared, if it is written `[key]`.
    pub fn key(&self) -> Option<KeyName> {
        self.0
            .children()
            .find(|node| node.kind() == SyntaxKind::KeyName)
            .map(KeyName)
    }

    /// The name of the field declared, if it is computed, as in `$name`.
    pub fn computed(&self) -> Option<ComputedName> {
        self.0.children().find_map(ComputedName::cast)
    }

    /// The pattern declared, if it is not a name.
    pub fn pattern(&self) -> Option<Pattern> {
        self.0
            .children()
            .find_map(|node| match Pattern::cast(node)? {
                Pattern::Name(_) => None,
                pattern => Some(pattern),
            })
    }

    /// The type written for it, if any.
    pub fn ty(&self) -> Option<TypeAnnotation> {
        self.0.children().find_map(TypeAnnotation::cast)
    }

    /// The `=`.
    pub fn eq_token(&self) -> Option<SyntaxToken> {
        token(&self.0, SyntaxKind::Eq)
    }

    /// The value.
    pub fn value(&self) -> Option<Expr> {
        self.0.children().find_map(Expr::cast)
    }
}

/// How an assignment changes its binding.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum AssignOp {
    /// `:=`: replace the value.
    Replace,
    /// `+=`, `-=` and the others: apply the operator to the value.
    Compound(BinaryOp),
}

/// `x := 1` or a compound assignment such as `x += 1`.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Assignment(SyntaxNode);

impl Assignment {
    /// The binding changed.
    pub fn target(&self) -> Option<NameRef> {
        self.0.children().find_map(NameRef::cast)
    }

    /// The operator and its token.
    pub fn op(&self) -> Option<(AssignOp, SyntaxToken)> {
        use SyntaxKind as K;
        tokens(&self.0).find_map(|token| {
            let op = match token.kind() {
                K::ColonEq => AssignOp::Replace,
                K::PlusEq => AssignOp::Compound(BinaryOp::Add),
                K::MinusEq => AssignOp::Compound(BinaryOp::Sub),
                K::StarEq => AssignOp::Compound(BinaryOp::Mul),
                K::Star2Eq => AssignOp::Compound(BinaryOp::Pow),
                K::SlashEq => AssignOp::Compound(BinaryOp::Div),
                K::Slash2Eq => AssignOp::Compound(BinaryOp::FloorDiv),
                K::PercentEq => AssignOp::Compound(BinaryOp::Rem),
                _ => return None,
            };
            Some((op, token))
        })
    }

    /// The value on the right.
    pub fn value(&self) -> Option<Expr> {
        // The target is a name, which is an expression too.
        let op = self.op()?.1;
        self.0
            .children()
            .filter(|node| node.text_range().start() >= op.text_range().end())
            .find_map(Expr::cast)
    }
}

/// `...base`.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Spread(SyntaxNode);

impl Spread {
    /// The object spread.
    pub fn value(&self) -> Option<Expr> {
        self.0.children().find_map(Expr::cast)
    }
}

/// An expression used as a statement.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct ExprStmt(SyntaxNode);

impl ExprStmt {
    /// The expression.
    pub fn expr(&self) -> Option<Expr> {
        self.0.children().find_map(Expr::cast)
    }

    /// Whether the statement holds a syntax error, already reported.
    pub fn has_error(&self) -> bool {
        self.0
            .descendants()
            .any(|node| node.kind() == SyntaxKind::Error)
    }
}

/// The name a binding declares.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Name(SyntaxNode);

impl Name {
    /// `node` as a name, if it is one.
    pub fn cast(node: SyntaxNode) -> Option<Self> {
        (node.kind() == SyntaxKind::Name).then_some(Self(node))
    }

    /// The name's token.
    ///
    /// # Panics
    ///
    /// If the parser built a name without a token, which it never does.
    pub fn token(&self) -> SyntaxToken {
        first_token(&self.0).expect("a name has a token")
    }

    /// The name, without backticks, or `None` if it is malformed.
    pub fn text(&self) -> Option<String> {
        token_name(&self.token())
    }
}

/// A name used in an expression or a type.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct NameRef(SyntaxNode);

impl NameRef {
    fn cast(node: SyntaxNode) -> Option<Self> {
        (node.kind() == SyntaxKind::NameRef).then_some(Self(node))
    }

    /// The name's token.
    ///
    /// # Panics
    ///
    /// If the parser built a name without a token, which it never does.
    pub fn token(&self) -> SyntaxToken {
        first_token(&self.0).expect("a name has a token")
    }

    /// The name, without backticks, or `None` if it is malformed.
    pub fn text(&self) -> Option<String> {
        token_name(&self.token())
    }
}

/// Whether `node`, a name, is a field's after a `.` or `?.`, as `print` is
/// in `x.print`: one that reads no name in scope, and is looked up as a
/// field or a method of the value before it.
pub fn is_field_name(node: &SyntaxNode) -> bool {
    node.parent().is_some_and(|parent| {
        parent.kind() == SyntaxKind::FieldExpr
            && tokens(&parent).any(|token| {
                matches!(token.kind(), SyntaxKind::Dot | SyntaxKind::QuestionDot)
                    && token.text_range().end() <= node.text_range().start()
            })
    })
}

fn token_name(token: &SyntaxToken) -> Option<String> {
    name_text(token.kind(), token.text())
        .ok()
        .map(str::to_owned)
}

/// `: Int`, the type written for a binding.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct TypeAnnotation(SyntaxNode);

impl TypeAnnotation {
    fn cast(node: SyntaxNode) -> Option<Self> {
        (node.kind() == SyntaxKind::TypeAnnotation).then_some(Self(node))
    }

    /// The type written.
    pub fn ty(&self) -> Option<TypeExpr> {
        self.0.children().find_map(TypeExpr::cast)
    }
}

/// An expression.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Expr {
    /// A number or `true` or `false`.
    Literal(Literal),
    /// A name.
    Name(NameRef),
    /// An expression in parentheses.
    Paren(ParenExpr),
    /// Statements in braces.
    Block(BlockExpr),
    /// A field of an object.
    Field(FieldExpr),
    /// An operator before its operand.
    Prefix(PrefixExpr),
    /// An operator between two operands.
    Binary(BinaryExpr),
    /// A comparison, or a chain of them.
    Comparison(ComparisonExpr),
    /// A string.
    String(StringExpr),
    /// `if c { … } else { … }`.
    If(IfExpr),
    /// `x is T`.
    Is(IsExpr),
    /// `[a, b]`.
    List(ListExpr),
    /// `xs[i]`.
    Index(IndexExpr),
    /// `a..b`.
    Range(RangeExpr),
    /// `match x { … }`.
    Match(MatchExpr),
    /// `for x in xs { … }`.
    For(ForExpr),
    /// `while c { … }`.
    While(WhileExpr),
    /// `break`.
    Break(BreakExpr),
    /// `continue`.
    Continue(ContinueExpr),
    /// `f(a, b)`.
    Call(CallExpr),
    /// `x => x * 2`.
    Lambda(LambdaExpr),
    /// `return value`.
    Return(ReturnExpr),
    /// `this`.
    This(ThisExpr),
    /// `Toolchain::C`.
    Path(Path),
    /// `List<Int>` or `f<Int>`: a name given types.
    Generic(GenericExpr),
    /// `Version{ "1.3" }`: a value of a named type.
    Construct(ConstructExpr),
    /// `type { width: Int }`: a type written as a value.
    TypeValue(TypeValue),
    /// `typeof x`.
    Typeof(TypeofExpr),
    /// `(x: Int)`.
    Ascribe(AscribeExpr),
    /// `throw error`.
    Throw(ThrowExpr),
    /// An abort with a reason.
    Abort(AbortExpr),
    /// `try value catch fallback`.
    Try(TryExpr),
    /// `assert condition`.
    Assert(AssertExpr),
    /// `test@boots` or `Toolchain::C@gcc`.
    KindedName(KindedName),
    /// `lib.test@boots`.
    KindedField(KindedField),
}

impl Expr {
    /// `node` as an expression, if it is one.
    pub fn cast(node: SyntaxNode) -> Option<Self> {
        Some(match node.kind() {
            SyntaxKind::Literal => Expr::Literal(Literal(node)),
            SyntaxKind::NameRef => Expr::Name(NameRef(node)),
            SyntaxKind::ParenExpr => Expr::Paren(ParenExpr(node)),
            SyntaxKind::BlockExpr => Expr::Block(BlockExpr(node)),
            SyntaxKind::FieldExpr => Expr::Field(FieldExpr(node)),
            SyntaxKind::PrefixExpr => Expr::Prefix(PrefixExpr(node)),
            SyntaxKind::BinaryExpr => Expr::Binary(BinaryExpr(node)),
            SyntaxKind::ComparisonExpr => Expr::Comparison(ComparisonExpr(node)),
            SyntaxKind::StringExpr => Expr::String(StringExpr(node)),
            SyntaxKind::IfExpr => Expr::If(IfExpr(node)),
            SyntaxKind::IsExpr => Expr::Is(IsExpr(node)),
            SyntaxKind::ListExpr => Expr::List(ListExpr(node)),
            SyntaxKind::IndexExpr => Expr::Index(IndexExpr(node)),
            SyntaxKind::RangeExpr => Expr::Range(RangeExpr(node)),
            SyntaxKind::MatchExpr => Expr::Match(MatchExpr(node)),
            SyntaxKind::ForExpr => Expr::For(ForExpr(node)),
            SyntaxKind::WhileExpr => Expr::While(WhileExpr(node)),
            SyntaxKind::BreakExpr => Expr::Break(BreakExpr(node)),
            SyntaxKind::ContinueExpr => Expr::Continue(ContinueExpr(node)),
            SyntaxKind::CallExpr => Expr::Call(CallExpr(node)),
            SyntaxKind::LambdaExpr => Expr::Lambda(LambdaExpr(node)),
            SyntaxKind::ReturnExpr => Expr::Return(ReturnExpr(node)),
            SyntaxKind::ThisExpr => Expr::This(ThisExpr(node)),
            SyntaxKind::Path => Expr::Path(Path(node)),
            SyntaxKind::GenericExpr => Expr::Generic(GenericExpr(node)),
            SyntaxKind::ConstructExpr => Expr::Construct(ConstructExpr(node)),
            SyntaxKind::TypeValue => Expr::TypeValue(TypeValue(node)),
            SyntaxKind::TypeofExpr => Expr::Typeof(TypeofExpr(node)),
            SyntaxKind::AscribeExpr => Expr::Ascribe(AscribeExpr(node)),
            SyntaxKind::ThrowExpr => Expr::Throw(ThrowExpr(node)),
            SyntaxKind::AbortExpr => Expr::Abort(AbortExpr(node)),
            SyntaxKind::TryExpr => Expr::Try(TryExpr(node)),
            SyntaxKind::AssertExpr => Expr::Assert(AssertExpr(node)),
            SyntaxKind::KindedName => Expr::KindedName(KindedName(node)),
            SyntaxKind::KindedField => Expr::KindedField(KindedField(node)),
            _ => return None,
        })
    }

    /// The underlying node.
    pub fn syntax(&self) -> &SyntaxNode {
        match self {
            Expr::Literal(expr) => &expr.0,
            Expr::Name(expr) => &expr.0,
            Expr::Paren(expr) => &expr.0,
            Expr::Block(expr) => &expr.0,
            Expr::Field(expr) => &expr.0,
            Expr::Prefix(expr) => &expr.0,
            Expr::Binary(expr) => &expr.0,
            Expr::Comparison(expr) => &expr.0,
            Expr::String(expr) => &expr.0,
            Expr::If(expr) => &expr.0,
            Expr::Is(expr) => &expr.0,
            Expr::List(expr) => &expr.0,
            Expr::Index(expr) => &expr.0,
            Expr::Range(expr) => &expr.0,
            Expr::Match(expr) => &expr.0,
            Expr::For(expr) => &expr.0,
            Expr::While(expr) => &expr.0,
            Expr::Break(expr) => &expr.0,
            Expr::Continue(expr) => &expr.0,
            Expr::Call(expr) => &expr.0,
            Expr::Lambda(expr) => &expr.0,
            Expr::Return(expr) => &expr.0,
            Expr::This(expr) => &expr.0,
            Expr::Path(expr) => &expr.0,
            Expr::Generic(expr) => &expr.0,
            Expr::Construct(expr) => &expr.0,
            Expr::TypeValue(expr) => &expr.0,
            Expr::Typeof(expr) => &expr.0,
            Expr::Ascribe(expr) => &expr.0,
            Expr::Throw(expr) => &expr.0,
            Expr::Abort(expr) => &expr.0,
            Expr::Try(expr) => &expr.0,
            Expr::Assert(expr) => &expr.0,
            Expr::KindedName(expr) => &expr.0,
            Expr::KindedField(expr) => &expr.0,
        }
    }
}

/// A number, `true`, `false` or `none`.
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

/// Statements in braces: `{ … }`.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct BlockExpr(SyntaxNode);

impl BlockExpr {
    /// The parameters it declares, if it is a call's trailing block that
    /// declares them: `{ x => … }`.
    pub fn params(&self) -> Option<ParamList> {
        self.0.children().find_map(ParamList::cast)
    }

    /// The block's statements, in order.
    pub fn statements(&self) -> impl Iterator<Item = Stmt> {
        self.0.children().filter_map(Stmt::cast)
    }
}

/// A field of an object: `a.b`.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct FieldExpr(SyntaxNode);

impl FieldExpr {
    /// The object.
    pub fn object(&self) -> Option<Expr> {
        self.0.children().find_map(Expr::cast)
    }

    /// The field's name.
    pub fn field(&self) -> Option<NameRef> {
        // The object may itself be a name; the field's comes after the `.`.
        let dot = tokens(&self.0)
            .find(|token| matches!(token.kind(), SyntaxKind::Dot | SyntaxKind::QuestionDot))?;
        self.0
            .children()
            .filter(|node| node.text_range().start() >= dot.text_range().end())
            .find_map(NameRef::cast)
    }
}

impl FieldExpr {
    /// The field's name, if it is computed, as in `obj.$key`.
    pub fn computed(&self) -> Option<ComputedName> {
        self.0.children().find_map(ComputedName::cast)
    }

    /// The `?.` that reads the field only if the object is not `none`, if
    /// it is written so.
    pub fn question_dot(&self) -> Option<SyntaxToken> {
        token(&self.0, SyntaxKind::QuestionDot)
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
    In,
    NotIn,
    /// `??`: the left operand, unless it is `none`.
    Coalesce,
    /// `|`: the union of two types written as values.
    Union,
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
            K::InKw => BinaryOp::In,
            // `not` is only an infix operator as part of `not in`.
            K::NotKw => BinaryOp::NotIn,
            K::Question2 => BinaryOp::Coalesce,
            K::Pipe => BinaryOp::Union,
            _ => return None,
        })
    }

    /// Whether it groups to the left, so that `a op b op c` is `(a op b)
    /// op c`, and a chain of it nests along its left side.
    pub fn groups_left(self) -> bool {
        !matches!(
            self,
            BinaryOp::Pow | BinaryOp::Coalesce | BinaryOp::In | BinaryOp::NotIn
        )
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
            BinaryOp::In => "in",
            BinaryOp::NotIn => "not in",
            BinaryOp::Coalesce => "??",
            BinaryOp::Union => "|",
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
        tokens(&self.0).filter_map(|token| Some((CompareOp::from_kind(token.kind())?, token)))
    }
}

/// Operators between operands: one, or a chain of operators that group to
/// the left and bind equally, as in `a + b - c`, which means `(a + b) - c`.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct BinaryExpr(SyntaxNode);

/// An operator of a [`BinaryExpr`], with its first token, and the operand
/// after it, unless the input lacks it.
pub type BinaryStep = (BinaryOp, SyntaxToken, Option<Expr>);

impl BinaryExpr {
    /// The first operand, unless the input lacks it, and each operator, in
    /// order, with the operand after it. `not in` is one operator.
    pub fn chain(&self) -> (Option<Expr>, Vec<BinaryStep>) {
        let mut first = None;
        let mut steps: Vec<BinaryStep> = Vec::new();
        let mut after_not = false;
        for element in self.0.children_with_tokens() {
            match element {
                rowan::NodeOrToken::Node(node) => {
                    let Some(expr) = Expr::cast(node) else {
                        continue;
                    };
                    match steps.last_mut() {
                        None if first.is_none() => first = Some(expr),
                        Some((_, _, operand @ None)) => *operand = Some(expr),
                        _ => {}
                    }
                    after_not = false;
                }
                rowan::NodeOrToken::Token(token) => {
                    if token.kind().is_trivia() {
                        continue;
                    }
                    // The `in` of `not in`.
                    if after_not && token.kind() == SyntaxKind::InKw {
                        after_not = false;
                        continue;
                    }
                    if let Some(op) = BinaryOp::from_kind(token.kind()) {
                        after_not = token.kind() == SyntaxKind::NotKw;
                        steps.push((op, token, None));
                    }
                }
            }
        }
        (first, steps)
    }
}

/// The string of an extern provider.
fn extern_provider(declaration: &SyntaxNode) -> Option<StringExpr> {
    let provider = declaration
        .children()
        .find(|node| node.kind() == SyntaxKind::ExternProvider)?;
    provider
        .children()
        .find_map(|node| match Expr::cast(node)? {
            Expr::String(string) => Some(string),
            _ => None,
        })
}

/// A string: `"…"`, perhaps tagged, as in `r"…"`.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct StringExpr(SyntaxNode);

/// A part of a string.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum StringPart {
    /// Text, as written.
    Text(SyntaxToken),
    /// `{expression}`.
    Interpolation(Interpolation),
}

impl StringExpr {
    /// The tag before the opening quotes, if any.
    pub fn tag(&self) -> Option<SyntaxToken> {
        token(&self.0, SyntaxKind::StringTag)
    }

    /// The opening quotes.
    pub fn open(&self) -> Option<SyntaxToken> {
        token(&self.0, SyntaxKind::StringOpen)
    }

    /// Whether the string is raw: tagged `r`, with no escapes and no
    /// interpolations.
    pub fn is_raw(&self) -> bool {
        self.tag().is_some_and(|tag| tag.text() == "r")
    }

    /// Whether the string has its closing quotes.
    pub fn is_closed(&self) -> bool {
        token(&self.0, SyntaxKind::StringClose).is_some()
    }

    /// The text and interpolations between the quotes, in order.
    pub fn parts(&self) -> impl Iterator<Item = StringPart> {
        self.0
            .children_with_tokens()
            .filter_map(|element| match element {
                rowan::NodeOrToken::Token(token) if token.kind() == SyntaxKind::StringContent => {
                    Some(StringPart::Text(token))
                }
                rowan::NodeOrToken::Node(node) if node.kind() == SyntaxKind::Interpolation => {
                    Some(StringPart::Interpolation(Interpolation(node)))
                }
                _ => None,
            })
    }
}

/// `{expression}` in a string.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Interpolation(SyntaxNode);

impl Interpolation {
    /// The expression.
    pub fn expr(&self) -> Option<Expr> {
        self.0.children().find_map(Expr::cast)
    }
}

/// `[a, b, ...rest]`.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct ListExpr(SyntaxNode);

/// An item of a list literal.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum ListItem {
    /// One item.
    Expr(Expr),
    /// `...xs`: every item of a list.
    Spread(Spread),
}

impl ListExpr {
    /// The items, in order.
    pub fn items(&self) -> impl Iterator<Item = ListItem> {
        self.0.children().filter_map(|node| {
            if node.kind() == SyntaxKind::Spread {
                Some(ListItem::Spread(Spread(node)))
            } else {
                Expr::cast(node).map(ListItem::Expr)
            }
        })
    }
}

/// `xs[i]`, or `xs[a..b]`, a slice.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct IndexExpr(SyntaxNode);

impl IndexExpr {
    fn open(&self) -> Option<SyntaxToken> {
        token(&self.0, SyntaxKind::LBracket)
    }

    /// What is indexed.
    pub fn base(&self) -> Option<Expr> {
        let open = self.open()?.text_range().start();
        self.0
            .children()
            .filter(|node| node.text_range().end() <= open)
            .find_map(Expr::cast)
    }

    /// The index, or the range of a slice.
    pub fn index(&self) -> Option<Expr> {
        let open = self.open()?.text_range().end();
        self.0
            .children()
            .filter(|node| node.text_range().start() >= open)
            .find_map(Expr::cast)
    }
}

/// `a..b` or `a..=b`, either end of which can be left out in a slice.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct RangeExpr(SyntaxNode);

impl RangeExpr {
    /// The operator: `..` or `..=`.
    pub fn op(&self) -> Option<SyntaxToken> {
        tokens(&self.0).find(|token| matches!(token.kind(), SyntaxKind::Dot2 | SyntaxKind::Dot2Eq))
    }

    /// Whether the range includes its end.
    pub fn is_inclusive(&self) -> bool {
        self.op().is_some_and(|op| op.kind() == SyntaxKind::Dot2Eq)
    }

    /// The start, if it is written.
    pub fn start(&self) -> Option<Expr> {
        let op = self.op()?.text_range().start();
        self.0
            .children()
            .filter(|node| node.text_range().end() <= op)
            .find_map(Expr::cast)
    }

    /// The end, if it is written.
    pub fn end(&self) -> Option<Expr> {
        let op = self.op()?.text_range().end();
        self.0
            .children()
            .filter(|node| node.text_range().start() >= op)
            .find_map(Expr::cast)
    }
}

/// `if c { … }`, perhaps with `else { … }` or `else if …`.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct IfExpr(SyntaxNode);

/// What follows `else`.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum ElseBranch {
    /// `else { … }`.
    Block(BlockExpr),
    /// `else if …`.
    If(IfExpr),
}

impl IfExpr {
    /// The expressions before `else`, or all of them if there is none.
    fn before_else(&self) -> Vec<Expr> {
        let end = token(&self.0, SyntaxKind::ElseKw).map_or(self.0.text_range().end(), |token| {
            token.text_range().start()
        });
        self.0
            .children()
            .filter(|node| node.text_range().end() <= end)
            .filter_map(Expr::cast)
            .collect()
    }

    /// The condition.
    pub fn condition(&self) -> Option<Expr> {
        match &self.before_else()[..] {
            [condition, _] => Some(condition.clone()),
            // A lone block is the body: a condition never starts with `{`.
            [Expr::Block(_)] | [] => None,
            [condition] => Some(condition.clone()),
            _ => None,
        }
    }

    /// The block run when the condition is `true`.
    pub fn then_branch(&self) -> Option<BlockExpr> {
        match self.before_else().last() {
            Some(Expr::Block(block)) => Some(block.clone()),
            _ => None,
        }
    }

    /// The `else` token, if there is one.
    pub fn else_token(&self) -> Option<SyntaxToken> {
        token(&self.0, SyntaxKind::ElseKw)
    }

    /// What follows `else`, if anything does.
    pub fn else_branch(&self) -> Option<ElseBranch> {
        let after = self.else_token()?.text_range().end();
        self.0
            .children()
            .filter(|node| node.text_range().start() >= after)
            .find_map(|node| match Expr::cast(node)? {
                Expr::Block(block) => Some(ElseBranch::Block(block)),
                Expr::If(expr) => Some(ElseBranch::If(expr)),
                _ => None,
            })
    }
}

/// What declares names: a name, or a pattern that takes a value apart.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Pattern {
    /// A name.
    Name(Name),
    /// `{ name; version }`.
    Object(ObjectPattern),
    /// `[first, ...rest]`.
    List(ListPattern),
}

impl Pattern {
    /// `node` as a pattern, if it is one.
    pub fn cast(node: SyntaxNode) -> Option<Self> {
        Some(match node.kind() {
            SyntaxKind::Name => Pattern::Name(Name(node)),
            SyntaxKind::ObjectPattern => Pattern::Object(ObjectPattern(node)),
            SyntaxKind::ListPattern => Pattern::List(ListPattern(node)),
            _ => return None,
        })
    }

    /// The underlying node.
    pub fn syntax(&self) -> &SyntaxNode {
        match self {
            Pattern::Name(name) => &name.0,
            Pattern::Object(pattern) => &pattern.0,
            Pattern::List(pattern) => &pattern.0,
        }
    }
}

/// `{ name; version }`: takes the fields it names from an object.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct ObjectPattern(SyntaxNode);

impl ObjectPattern {
    /// The fields' names, in order.
    pub fn names(&self) -> impl Iterator<Item = Name> {
        self.0.children().filter_map(Name::cast)
    }
}

/// `[first, second, ...rest]`: takes the items of a list by position.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct ListPattern(SyntaxNode);

/// An item of a list pattern.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum ListPatternItem {
    /// One item, taken apart by a pattern.
    Pattern(Pattern),
    /// `...rest`: the items left.
    Rest(RestPattern),
}

impl ListPattern {
    /// The items, in order.
    pub fn items(&self) -> impl Iterator<Item = ListPatternItem> {
        self.0.children().filter_map(|node| {
            if node.kind() == SyntaxKind::RestPattern {
                Some(ListPatternItem::Rest(RestPattern(node)))
            } else {
                Pattern::cast(node).map(ListPatternItem::Pattern)
            }
        })
    }
}

/// `...rest` in a list pattern.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct RestPattern(SyntaxNode);

impl RestPattern {
    /// The name the items left are given.
    pub fn name(&self) -> Option<Name> {
        self.0.children().find_map(Name::cast)
    }
}

/// `while c { … }`.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct WhileExpr(SyntaxNode);

impl WhileExpr {
    /// The condition.
    pub fn condition(&self) -> Option<Expr> {
        let exprs: Vec<Expr> = self.0.children().filter_map(Expr::cast).collect();
        match &exprs[..] {
            [condition, Expr::Block(_)] => Some(condition.clone()),
            [Expr::Block(_)] | [] => None,
            [condition, ..] => Some(condition.clone()),
        }
    }

    /// The body.
    pub fn body(&self) -> Option<BlockExpr> {
        let exprs: Vec<Expr> = self.0.children().filter_map(Expr::cast).collect();
        match exprs.last() {
            Some(Expr::Block(block)) => Some(block.clone()),
            _ => None,
        }
    }
}

/// `for x in xs if c { … }`.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct ForExpr(SyntaxNode);

impl ForExpr {
    /// The patterns before `in`: one, or two, as in `for i, x`.
    pub fn patterns(&self) -> Vec<Pattern> {
        self.0.children().filter_map(Pattern::cast).collect()
    }

    /// The expressions after the `kind` token, other than the body, and
    /// before the token `before`, if there is one.
    fn between(&self, kind: SyntaxKind, before: Option<SyntaxKind>) -> Option<Expr> {
        let start = token(&self.0, kind)?.text_range().end();
        let end = before
            .and_then(|before| token(&self.0, before))
            .map_or(self.0.text_range().end(), |token| {
                token.text_range().start()
            });
        let body = self.body();
        self.0
            .children()
            .filter(|node| node.text_range().start() >= start && node.text_range().end() <= end)
            .filter(|node| body.as_ref().is_none_or(|body| body.0 != *node))
            .find_map(Expr::cast)
    }

    /// What is iterated.
    pub fn iterable(&self) -> Option<Expr> {
        self.between(SyntaxKind::InKw, Some(SyntaxKind::IfKw))
    }

    /// The filter, if there is one.
    pub fn filter(&self) -> Option<Expr> {
        self.between(SyntaxKind::IfKw, None)
    }

    /// The `if` before the filter, if there is one.
    pub fn filter_token(&self) -> Option<SyntaxToken> {
        token(&self.0, SyntaxKind::IfKw)
    }

    /// The body.
    pub fn body(&self) -> Option<BlockExpr> {
        match self.0.children().filter_map(Expr::cast).last() {
            Some(Expr::Block(block)) => Some(block),
            _ => None,
        }
    }
}

/// `break`.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct BreakExpr(SyntaxNode);

/// `continue`.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct ContinueExpr(SyntaxNode);

/// `match x { T => … }`.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct MatchExpr(SyntaxNode);

impl MatchExpr {
    /// The value matched.
    pub fn scrutinee(&self) -> Option<Expr> {
        let open = token(&self.0, SyntaxKind::LBrace).map_or(self.0.text_range().end(), |token| {
            token.text_range().start()
        });
        self.0
            .children()
            .filter(|node| node.text_range().end() <= open)
            .find_map(Expr::cast)
    }

    /// The arms, in order.
    pub fn arms(&self) -> impl Iterator<Item = MatchArm> {
        self.0
            .children()
            .filter(|node| node.kind() == SyntaxKind::MatchArm)
            .map(MatchArm)
    }
}

/// `T => value` in a `match`.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct MatchArm(SyntaxNode);

impl MatchArm {
    /// The `else` that makes this arm match whatever is left, if it does.
    pub fn else_token(&self) -> Option<SyntaxToken> {
        token(&self.0, SyntaxKind::ElseKw)
    }

    fn arrow(&self) -> Option<SyntaxToken> {
        token(&self.0, SyntaxKind::FatArrow)
    }

    /// The type the arm matches, unless it is `else`.
    pub fn pattern(&self) -> Option<TypeExpr> {
        let end = self.arrow().map_or(self.0.text_range().end(), |arrow| {
            arrow.text_range().start()
        });
        self.0
            .children()
            .filter(|node| node.text_range().end() <= end)
            .find_map(TypeExpr::cast)
    }

    /// An assignment written as the arm's value, which is an error.
    pub fn assignment(&self) -> Option<Assignment> {
        self.0.children().find_map(|node| match Stmt::cast(node)? {
            Stmt::Assignment(assignment) => Some(assignment),
            _ => None,
        })
    }

    /// The value the arm gives.
    pub fn body(&self) -> Option<Expr> {
        let arrow = self.arrow()?.text_range().end();
        self.0
            .children()
            .filter(|node| node.text_range().start() >= arrow)
            .find_map(Expr::cast)
    }
}

/// `fn name(params): Type { … }`.
///
/// A `defkind` and a definition written with its kind are definitions too,
/// and their parts are read the same way: [`KindDef::definition`] and
/// [`KindedDef::definition`] give each as one of these.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct FnDef(SyntaxNode);

impl FnDef {
    /// The `defkind` this is, if it is one.
    pub fn as_kind(&self) -> Option<KindDef> {
        (self.0.kind() == SyntaxKind::KindDef).then(|| KindDef(self.0.clone()))
    }

    /// The definition written with its kind this is, if it is one.
    pub fn as_kinded(&self) -> Option<KindedDef> {
        (self.0.kind() == SyntaxKind::KindedDef).then(|| KindedDef(self.0.clone()))
    }

    /// The property's declaration this is, if it is one.
    pub fn as_property(&self) -> Option<PropertyDecl> {
        (self.0.kind() == SyntaxKind::PropertyDecl).then(|| PropertyDecl(self.0.clone()))
    }

    /// The `:` before its result's type, if it is written: the mark of an
    /// unordered definition.
    pub fn colon(&self) -> Option<SyntaxToken> {
        token(&self.0, SyntaxKind::Colon)
    }

    /// The name it defines. In a dotted definition, it is the last name,
    /// after the [`prefix`](Self::prefix).
    pub fn name(&self) -> Option<Name> {
        self.0.children().find_map(Name::cast)
    }

    /// The names before the name it defines, as in `fn dev.peios.build()`.
    pub fn prefix(&self) -> Option<DottedPrefix> {
        self.0.children().find_map(DottedPrefix::cast)
    }

    /// The `let` that makes it private to its file, if there is one.
    pub fn let_token(&self) -> Option<SyntaxToken> {
        token(&self.0, SyntaxKind::LetKw)
    }

    /// The word `static`, if it is written: a function that belongs to a
    /// type and is not called on a value.
    pub fn static_token(&self) -> Option<SyntaxToken> {
        tokens(&self.0).find(|token| token.kind() == SyntaxKind::Ident && token.text() == "static")
    }

    /// The word `extern`, if it is written: an operation, whose host
    /// provides what it does, which has no body.
    pub fn extern_token(&self) -> Option<SyntaxToken> {
        tokens(&self.0).find(|token| token.kind() == SyntaxKind::Ident && token.text() == "extern")
    }

    /// The quoted provider, if written after `extern`.
    pub fn extern_provider(&self) -> Option<StringExpr> {
        extern_provider(&self.0)
    }

    /// The `fn` that starts it.
    pub fn fn_token(&self) -> Option<SyntaxToken> {
        token(&self.0, SyntaxKind::FnKw)
    }

    /// Its parameters.
    pub fn params(&self) -> Option<ParamList> {
        self.0.children().find_map(ParamList::cast)
    }

    /// Its type parameters, if it has any.
    pub fn type_params(&self) -> Option<TypeParamList> {
        self.0.children().find_map(TypeParamList::cast)
    }

    /// Its name, if it is computed, as in `fn $name()`.
    pub fn computed(&self) -> Option<ComputedName> {
        self.0.children().find_map(ComputedName::cast)
    }

    /// The type written for its result, if any: after its parameters, so
    /// that the kind a definition is written with is not read as one.
    pub fn result(&self) -> Option<TypeExpr> {
        let after = self
            .params()
            .map_or(0.into(), |params| params.syntax().text_range().end());
        self.0
            .children()
            .filter(|node| node.text_range().start() >= after)
            .find_map(TypeExpr::cast)
    }

    /// The `->` that marks it as one that may have effects, if any.
    pub fn arrow(&self) -> Option<SyntaxToken> {
        token(&self.0, SyntaxKind::Arrow)
    }

    /// The errors it is written to throw, if they are.
    pub fn throws(&self) -> Option<ThrowsClause> {
        self.0.children().find_map(ThrowsClause::cast)
    }

    /// Its body.
    pub fn body(&self) -> Option<BlockExpr> {
        self.0.children().find_map(|node| match Expr::cast(node)? {
            Expr::Block(block) => Some(block),
            _ => None,
        })
    }

    /// The properties put on it.
    pub fn properties(&self) -> impl Iterator<Item = PropertyUse> + use<> {
        properties(&self.0)
    }
}

/// The key a definition of a kind is named by, among the names of the
/// block it is declared in: the kind's name, `@`, and the definition's
/// name, whole, as `test@boots` or `package@dev.peios.installerd`. No name
/// can hold `@`, so it is never another name's.
pub fn kinded_key(kind: &str, name: &str) -> String {
    format!("{kind}@{name}")
}

/// `defkind test<R>(name: String, body: () -> R) -> R { … }`: a kind.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct KindDef(SyntaxNode);

/// `test boots() { … }` or `Toolchain::C gcc() { … }`: a definition
/// written with its kind.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct KindedDef(SyntaxNode);

/// The parts a `defkind` and a definition written with its kind share with
/// a function's definition.
macro_rules! definition_parts {
    ($($ty:ident),*) => {$(
        impl $ty {
            /// The name it defines. In a dotted definition, it is the last
            /// name, after the [`prefix`](Self::prefix).
            pub fn name(&self) -> Option<Name> {
                self.0.children().find_map(Name::cast)
            }

            /// The names before the name it defines, as in `package
            /// dev.peios.installerd()`.
            pub fn prefix(&self) -> Option<DottedPrefix> {
                self.0.children().find_map(DottedPrefix::cast)
            }

            /// Its name, if it is computed, as in `test $name()`.
            pub fn computed(&self) -> Option<ComputedName> {
                self.0.children().find_map(ComputedName::cast)
            }

            /// The `let` that makes it private to its file, if there is
            /// one.
            pub fn let_token(&self) -> Option<SyntaxToken> {
                token(&self.0, SyntaxKind::LetKw)
            }

            /// The properties put on it.
            pub fn properties(&self) -> impl Iterator<Item = PropertyUse> {
                properties(&self.0)
            }

            /// Its type parameters, if it has any.
            pub fn type_params(&self) -> Option<TypeParamList> {
                self.0.children().find_map(TypeParamList::cast)
            }

            /// Its parameters.
            pub fn params(&self) -> Option<ParamList> {
                self.0.children().find_map(ParamList::cast)
            }

            /// The type written for its result, if any: after its
            /// parameters.
            pub fn result(&self) -> Option<TypeExpr> {
                let params = self.params()?.syntax().text_range().end();
                self.0
                    .children()
                    .filter(|node| node.text_range().start() >= params)
                    .find_map(TypeExpr::cast)
            }

            /// The `->` that marks it as ordered, if any.
            pub fn arrow(&self) -> Option<SyntaxToken> {
                token(&self.0, SyntaxKind::Arrow)
            }

            /// The errors it is written to throw, if they are.
            pub fn throws(&self) -> Option<ThrowsClause> {
                self.0.children().find_map(ThrowsClause::cast)
            }

            /// Its body.
            pub fn body(&self) -> Option<BlockExpr> {
                self.0.children().find_map(|node| match Expr::cast(node)? {
                    Expr::Block(block) => Some(block),
                    _ => None,
                })
            }
        }
    )*};
}

definition_parts!(KindDef, KindedDef);

impl KindDef {
    /// It as a definition, whose parts are read as a function's are.
    pub fn definition(&self) -> FnDef {
        FnDef(self.0.clone())
    }

    /// The word `defkind`.
    pub fn defkind_token(&self) -> Option<SyntaxToken> {
        tokens(&self.0).find(|token| token.kind() == SyntaxKind::Ident && token.text() == "defkind")
    }
}

impl KindedDef {
    /// It as a definition, whose parts are read as a function's are.
    pub fn definition(&self) -> FnDef {
        FnDef(self.0.clone())
    }

    /// Its name, whole: a dotted one with its prefix, as
    /// `dev.peios.installerd`. `None` if a part is missing or computed.
    pub fn full_name(&self) -> Option<String> {
        let mut parts: Vec<String> = match self.prefix() {
            Some(prefix) => prefix
                .names()
                .iter()
                .map(Name::text)
                .collect::<Option<_>>()?,
            None => Vec::new(),
        };
        parts.push(self.name()?.text()?.to_string());
        Some(parts.join("."))
    }

    /// The key it is declared under, as [`kinded_key`] makes it, if its
    /// kind and its name are written: `test@boots`, or `Toolchain::C@gcc`
    /// for a kind keyed on an enum.
    pub fn key(&self) -> Option<String> {
        Some(kinded_key(&self.kind()?.text()?, &self.full_name()?))
    }

    /// The kind it is written with: a name, as `test`, or a member of an
    /// enum keyed kind, as `Toolchain::C`.
    pub fn kind(&self) -> Option<KindHead> {
        self.0.children().find_map(|node| match node.kind() {
            SyntaxKind::NameRef => Some(KindHead::Name(NameRef(node))),
            SyntaxKind::Path => Some(KindHead::Member(Path(node))),
            _ => None,
        })
    }
}

/// What names a kind: its name, or a member of the enum it is keyed on.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum KindHead {
    /// `test`, in `test boots()` or `test@boots`.
    Name(NameRef),
    /// `Toolchain::C`, in `Toolchain::C gcc()` or `Toolchain::C@gcc`.
    Member(Path),
}

impl KindHead {
    /// The kind as written, `test` or `Toolchain::C`, if it is written
    /// well.
    pub fn text(&self) -> Option<String> {
        match self {
            KindHead::Name(name) => name.text(),
            KindHead::Member(path) => {
                let parts: Vec<String> = path
                    .segments()
                    .iter()
                    .map(NameRef::text)
                    .collect::<Option<_>>()?;
                Some(parts.join("::"))
            }
        }
    }

    /// The underlying node.
    pub fn syntax(&self) -> &SyntaxNode {
        match self {
            KindHead::Name(name) => name.syntax(),
            KindHead::Member(path) => path.syntax(),
        }
    }
}

/// `property timeout(seconds: Int)` or `property repeated tag(name:
/// String)`: a property's declaration.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct PropertyDecl(SyntaxNode);

impl PropertyDecl {
    /// It as a definition, whose parts are read as a function's are: one
    /// with no result and no body.
    pub fn definition(&self) -> FnDef {
        FnDef(self.0.clone())
    }

    /// The name it declares.
    pub fn name(&self) -> Option<Name> {
        self.0.children().find_map(Name::cast)
    }

    /// The `let` that makes it private to its file, if there is one.
    pub fn let_token(&self) -> Option<SyntaxToken> {
        token(&self.0, SyntaxKind::LetKw)
    }

    /// The word `repeated`, if it is written: a property that can be put
    /// on a declaration more than once.
    pub fn repeated_token(&self) -> Option<SyntaxToken> {
        let name = self.name()?.syntax().text_range().start();
        tokens(&self.0).find(|token| {
            token.kind() == SyntaxKind::Ident
                && token.text() == "repeated"
                && token.text_range().end() <= name
        })
    }

    /// The properties put on it.
    pub fn properties(&self) -> impl Iterator<Item = PropertyUse> {
        properties(&self.0)
    }

    /// Its type parameters, which a property cannot have, if written.
    pub fn type_params(&self) -> Option<TypeParamList> {
        self.0.children().find_map(TypeParamList::cast)
    }

    /// Its parameters.
    pub fn params(&self) -> Option<ParamList> {
        self.0.children().find_map(ParamList::cast)
    }
}

/// `#[timeout(30)]` or `#[slow]`: a property put on the declaration it is
/// part of.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct PropertyUse(SyntaxNode);

impl PropertyUse {
    fn cast(node: SyntaxNode) -> Option<Self> {
        (node.kind() == SyntaxKind::PropertyUse).then_some(Self(node))
    }

    /// The property, by its name, perhaps read through fields, as in
    /// `jig.timeout`.
    pub fn property(&self) -> Option<Expr> {
        self.0.children().find_map(|node| match node.kind() {
            SyntaxKind::NameRef | SyntaxKind::FieldExpr => Expr::cast(node),
            _ => None,
        })
    }

    /// Its arguments, unless it is written without brackets, as `#[slow]`.
    pub fn args(&self) -> Option<ArgList> {
        self.0
            .children()
            .find(|node| node.kind() == SyntaxKind::ArgList)
            .map(ArgList)
    }
}

/// The properties put on the declaration `node`: a statement's, or a
/// member's of a trait or an `impl`.
pub fn properties(node: &SyntaxNode) -> impl Iterator<Item = PropertyUse> + use<> {
    node.children().filter_map(PropertyUse::cast)
}

/// `test@boots` or `Toolchain::C@gcc`: a definition of a kind, by its
/// kind's name and its own.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct KindedName(SyntaxNode);

impl KindedName {
    /// The kind: its name, or a member of the enum it is keyed on.
    pub fn kind(&self) -> Option<KindHead> {
        self.0.children().find_map(|node| match node.kind() {
            SyntaxKind::NameRef => Some(KindHead::Name(NameRef(node))),
            SyntaxKind::Path => Some(KindHead::Member(Path(node))),
            _ => None,
        })
    }

    /// The `@`.
    pub fn at_token(&self) -> Option<SyntaxToken> {
        token(&self.0, SyntaxKind::At)
    }

    /// The `fn` of `fn@boots`, if that is how it is written: `fn` is the
    /// plain kind, whose definitions are named without it.
    pub fn fn_token(&self) -> Option<SyntaxToken> {
        token(&self.0, SyntaxKind::FnKw)
    }

    /// The definition's name, whole, as `boots` or
    /// `dev.peios.installerd`, if it is written well.
    pub fn name(&self) -> Option<String> {
        kinded_name(&self.0)
    }

    /// The key the definition is declared under, as [`kinded_key`] makes
    /// it, if it is written well.
    pub fn key(&self) -> Option<String> {
        Some(kinded_key(&self.kind()?.text()?, &self.name()?))
    }
}

/// `lib.test@boots`: a definition of a kind, read from an object.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct KindedField(SyntaxNode);

impl KindedField {
    /// The object it is read from.
    pub fn object(&self) -> Option<Expr> {
        self.0.children().find_map(Expr::cast)
    }

    /// The kind's name, after the dot.
    pub fn kind(&self) -> Option<NameRef> {
        self.0.children().filter_map(NameRef::cast).last()
    }

    /// The `@`.
    pub fn at_token(&self) -> Option<SyntaxToken> {
        token(&self.0, SyntaxKind::At)
    }

    /// The definition's name, whole, if it is written well.
    pub fn name(&self) -> Option<String> {
        kinded_name(&self.0)
    }
}

/// The name after the `@` among the tokens of `node`, with the dots of a
/// dotted one.
fn kinded_name(node: &SyntaxNode) -> Option<String> {
    let at = token(node, SyntaxKind::At)?.text_range().end();
    let mut name = String::new();
    for token in tokens(node).filter(|token| token.text_range().start() >= at) {
        match token.kind() {
            SyntaxKind::Dot => name.push('.'),
            kind if kind.is_name() => name.push_str(crate::name::text(kind, token.text()).ok()?),
            _ => {}
        }
    }
    (!name.is_empty()).then_some(name)
}

/// `(a: Int, b = 1)`: the parameters of a definition, a lambda or a
/// trailing block.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct ParamList(SyntaxNode);

impl ParamList {
    fn cast(node: SyntaxNode) -> Option<Self> {
        (node.kind() == SyntaxKind::ParamList).then_some(Self(node))
    }

    /// The parameters, in order.
    pub fn params(&self) -> impl Iterator<Item = Param> {
        self.0
            .children()
            .filter(|node| node.kind() == SyntaxKind::Param)
            .map(Param)
    }
}

/// One parameter: a pattern, perhaps with a type and a default.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Param(SyntaxNode);

impl Param {
    /// The pattern that names what it is given.
    pub fn pattern(&self) -> Option<Pattern> {
        self.0.children().find_map(Pattern::cast)
    }

    /// The type written for it, if any.
    pub fn ty(&self) -> Option<TypeAnnotation> {
        self.0.children().find_map(TypeAnnotation::cast)
    }

    /// Its default, if it has one.
    pub fn default(&self) -> Option<Expr> {
        self.0.children().find_map(Expr::cast)
    }

    /// The `...` that makes it take the arguments left, if any.
    pub fn rest(&self) -> Option<SyntaxToken> {
        token(&self.0, SyntaxKind::Dot3)
    }

    /// The `escaping` that lets a callable it is given be stored, if any.
    pub fn escaping(&self) -> Option<SyntaxToken> {
        tokens(&self.0)
            .find(|token| token.kind() == SyntaxKind::Ident && token.text() == "escaping")
    }
}

/// `f(a, name = b, ...rest)`, with a trailing block if there is one.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct CallExpr(SyntaxNode);

impl CallExpr {
    /// What is called.
    pub fn callee(&self) -> Option<Expr> {
        self.0
            .children()
            .take_while(|node| node.kind() != SyntaxKind::ArgList)
            .find_map(Expr::cast)
    }

    /// The arguments in parentheses.
    pub fn args(&self) -> Option<ArgList> {
        self.0
            .children()
            .find(|node| node.kind() == SyntaxKind::ArgList)
            .map(ArgList)
    }

    /// The block after the parentheses, if any.
    pub fn trailing(&self) -> Option<BlockExpr> {
        self.0
            .children()
            .skip_while(|node| node.kind() != SyntaxKind::ArgList)
            .find_map(|node| match Expr::cast(node)? {
                Expr::Block(block) => Some(block),
                _ => None,
            })
    }
}

/// A call's arguments.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct ArgList(SyntaxNode);

/// One argument of a call.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Arg {
    /// A value, given by position.
    Positional(Expr),
    /// `name = value`.
    Named(NamedArg),
    /// `...list`: a list's items, given by position.
    Spread(Spread),
}

impl ArgList {
    /// The arguments, in order.
    pub fn args(&self) -> impl Iterator<Item = Arg> {
        self.0.children().filter_map(|node| match node.kind() {
            SyntaxKind::NamedArg => Some(Arg::Named(NamedArg(node))),
            SyntaxKind::Spread => Some(Arg::Spread(Spread(node))),
            _ => Expr::cast(node).map(Arg::Positional),
        })
    }
}

impl Arg {
    /// The underlying node.
    pub fn syntax(&self) -> &SyntaxNode {
        match self {
            Arg::Positional(expr) => expr.syntax(),
            Arg::Named(arg) => &arg.0,
            Arg::Spread(arg) => &arg.0,
        }
    }
}

/// `name = value` among a call's arguments.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct NamedArg(SyntaxNode);

impl NamedArg {
    /// The parameter's name.
    pub fn name(&self) -> Option<Name> {
        self.0.children().find_map(Name::cast)
    }

    /// The value.
    pub fn value(&self) -> Option<Expr> {
        self.0.children().find_map(Expr::cast)
    }
}

/// `x => x * 2` or `(a, b) => { … }`.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct LambdaExpr(SyntaxNode);

impl LambdaExpr {
    /// Its parameters.
    pub fn params(&self) -> Option<ParamList> {
        self.0.children().find_map(ParamList::cast)
    }

    /// Its body, unless it is an assignment.
    pub fn body(&self) -> Option<Expr> {
        self.0.children().find_map(Expr::cast)
    }

    /// Its body, if it is an assignment: `x => total += x`.
    pub fn assignment(&self) -> Option<Assignment> {
        self.0.children().find_map(|node| match Stmt::cast(node)? {
            Stmt::Assignment(assignment) => Some(assignment),
            _ => None,
        })
    }
}

/// `return`, with the value it gives, if any.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct ReturnExpr(SyntaxNode);

impl ReturnExpr {
    /// The value given, if any.
    pub fn value(&self) -> Option<Expr> {
        self.0.children().find_map(Expr::cast)
    }
}

/// `this`.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct ThisExpr(SyntaxNode);

/// `throw error`, perhaps `from cause`.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct ThrowExpr(SyntaxNode);

impl ThrowExpr {
    /// The error thrown.
    pub fn value(&self) -> Option<Expr> {
        self.0.children().find_map(Expr::cast)
    }

    /// The word `from`, if a cause is given.
    pub fn from_token(&self) -> Option<SyntaxToken> {
        tokens(&self.0).find(|token| token.kind() == SyntaxKind::Ident && token.text() == "from")
    }

    /// The cause, after `from`.
    pub fn cause(&self) -> Option<Expr> {
        let from = self.from_token()?.text_range().end();
        self.0
            .children()
            .filter(|node| node.text_range().start() >= from)
            .find_map(Expr::cast)
    }
}

/// `abort reason`.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct AbortExpr(SyntaxNode);

impl AbortExpr {
    /// The reason for aborting.
    pub fn reason(&self) -> Option<Expr> {
        self.0.children().find_map(Expr::cast)
    }
}

/// `try value`, perhaps with a `catch`.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct TryExpr(SyntaxNode);

impl TryExpr {
    /// The `try` keyword.
    pub fn try_token(&self) -> Option<SyntaxToken> {
        token(&self.0, SyntaxKind::TryKw)
    }

    /// The value tried.
    pub fn body(&self) -> Option<Expr> {
        self.0.children().find_map(Expr::cast)
    }

    /// The `catch`, if there is one.
    pub fn catch(&self) -> Option<CatchClause> {
        self.0.children().find_map(CatchClause::cast)
    }
}

/// `catch fallback`, or `catch err { arms }`.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct CatchClause(SyntaxNode);

impl CatchClause {
    fn cast(node: SyntaxNode) -> Option<Self> {
        (node.kind() == SyntaxKind::CatchClause).then_some(Self(node))
    }

    /// The `catch` keyword.
    pub fn catch_token(&self) -> Option<SyntaxToken> {
        token(&self.0, SyntaxKind::CatchKw)
    }

    /// The name the error is given, before the arms.
    pub fn name(&self) -> Option<Name> {
        self.0.children().find_map(Name::cast)
    }

    /// Whether it has arms: a name and braces.
    pub fn has_arms(&self) -> bool {
        token(&self.0, SyntaxKind::LBrace).is_some()
    }

    /// The arms, in order.
    pub fn arms(&self) -> impl Iterator<Item = MatchArm> {
        self.0
            .children()
            .filter(|node| node.kind() == SyntaxKind::MatchArm)
            .map(MatchArm)
    }

    /// The value given for any error, if it has no arms.
    pub fn value(&self) -> Option<Expr> {
        if self.has_arms() {
            return None;
        }
        self.0.children().find_map(Expr::cast)
    }
}

/// `assert condition`, perhaps with a message after a comma.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct AssertExpr(SyntaxNode);

impl AssertExpr {
    /// The `assert` keyword.
    pub fn assert_token(&self) -> Option<SyntaxToken> {
        token(&self.0, SyntaxKind::AssertKw)
    }

    /// The condition.
    pub fn condition(&self) -> Option<Expr> {
        let end = token(&self.0, SyntaxKind::Comma).map_or(self.0.text_range().end(), |comma| {
            comma.text_range().start()
        });
        self.0
            .children()
            .filter(|node| node.text_range().end() <= end)
            .find_map(Expr::cast)
    }

    /// The message or error after the comma, if any.
    pub fn message(&self) -> Option<Expr> {
        let comma = token(&self.0, SyntaxKind::Comma)?.text_range().end();
        self.0
            .children()
            .filter(|node| node.text_range().start() >= comma)
            .find_map(Expr::cast)
    }
}

/// `throws E`.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct ThrowsClause(SyntaxNode);

impl ThrowsClause {
    fn cast(node: SyntaxNode) -> Option<Self> {
        (node.kind() == SyntaxKind::ThrowsClause).then_some(Self(node))
    }

    /// The errors written.
    pub fn ty(&self) -> Option<TypeExpr> {
        self.0.children().find_map(TypeExpr::cast)
    }
}

/// `x is T`.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct IsExpr(SyntaxNode);

impl IsExpr {
    /// The value tested.
    pub fn operand(&self) -> Option<Expr> {
        let is = token(&self.0, SyntaxKind::IsKw)?.text_range().start();
        self.0
            .children()
            .filter(|node| node.text_range().end() <= is)
            .find_map(Expr::cast)
    }

    /// The type it is tested against.
    pub fn ty(&self) -> Option<TypeExpr> {
        let is = token(&self.0, SyntaxKind::IsKw)?.text_range().end();
        self.0
            .children()
            .filter(|node| node.text_range().start() >= is)
            .find_map(TypeExpr::cast)
    }
}

/// A type, as written.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum TypeExpr {
    /// A type's name, such as `Int`.
    Name(NameRef),
    /// A literal, such as `"debug"`.
    Literal(LiteralType),
    /// `A | B`.
    Union(UnionType),
    /// `T?`.
    Optional(OptionalType),
    /// `List<T>`.
    Generic(GenericType),
    /// `[A, B]`.
    Tuple(TupleType),
    /// `{ width: Int; height: Int }`.
    Object(ObjectType),
    /// `(Int): Int` or `(Int) -> Int`.
    Callable(CallableType),
    /// `(T)`.
    Paren(ParenType),
    /// `escaping T`, which only a callable type's parameter can be.
    Escaping(EscapingType),
    /// `Toolchain::C`.
    Path(Path),
    /// `typeof x`.
    Typeof(TypeofType),
}

impl TypeExpr {
    /// `node` as a type, if it is one.
    pub fn cast(node: SyntaxNode) -> Option<Self> {
        Some(match node.kind() {
            SyntaxKind::NameRef => TypeExpr::Name(NameRef(node)),
            SyntaxKind::LiteralType => TypeExpr::Literal(LiteralType(node)),
            SyntaxKind::UnionType => TypeExpr::Union(UnionType(node)),
            SyntaxKind::OptionalType => TypeExpr::Optional(OptionalType(node)),
            SyntaxKind::GenericType => TypeExpr::Generic(GenericType(node)),
            SyntaxKind::TupleType => TypeExpr::Tuple(TupleType(node)),
            SyntaxKind::ObjectType => TypeExpr::Object(ObjectType(node)),
            SyntaxKind::CallableType => TypeExpr::Callable(CallableType(node)),
            SyntaxKind::ParenType => TypeExpr::Paren(ParenType(node)),
            SyntaxKind::EscapingType => TypeExpr::Escaping(EscapingType(node)),
            SyntaxKind::Path => TypeExpr::Path(Path(node)),
            SyntaxKind::TypeofType => TypeExpr::Typeof(TypeofType(node)),
            _ => return None,
        })
    }

    /// The underlying node.
    pub fn syntax(&self) -> &SyntaxNode {
        match self {
            TypeExpr::Name(ty) => &ty.0,
            TypeExpr::Literal(ty) => &ty.0,
            TypeExpr::Union(ty) => &ty.0,
            TypeExpr::Optional(ty) => &ty.0,
            TypeExpr::Generic(ty) => &ty.0,
            TypeExpr::Tuple(ty) => &ty.0,
            TypeExpr::Object(ty) => &ty.0,
            TypeExpr::Callable(ty) => &ty.0,
            TypeExpr::Paren(ty) => &ty.0,
            TypeExpr::Escaping(ty) => &ty.0,
            TypeExpr::Path(ty) => &ty.0,
            TypeExpr::Typeof(ty) => &ty.0,
        }
    }
}

/// `T?`: `T` or `none`.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct OptionalType(SyntaxNode);

impl OptionalType {
    /// `T`.
    pub fn inner(&self) -> Option<TypeExpr> {
        self.0.children().find_map(TypeExpr::cast)
    }
}

/// `List<T>`: a type's name, given types.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct GenericType(SyntaxNode);

impl GenericType {
    /// The type's name, unless it is a path.
    pub fn name(&self) -> Option<NameRef> {
        self.0.children().find_map(NameRef::cast)
    }

    /// The type's path, if it is one, as in `Result::Ok<Int>`.
    pub fn path(&self) -> Option<Path> {
        self.0
            .children()
            .find(|node| node.kind() == SyntaxKind::Path)
            .map(Path)
    }

    /// The types it is given, in order.
    pub fn args(&self) -> Vec<TypeExpr> {
        type_list(&self.0)
    }
}

/// `[A, B]`, the type of lists of a known length.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct TupleType(SyntaxNode);

impl TupleType {
    /// The items' types, in order.
    pub fn items(&self) -> Vec<TypeExpr> {
        type_list(&self.0)
    }
}

/// `{ width: Int; height: Int }`.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct ObjectType(SyntaxNode);

impl ObjectType {
    /// The fields, in order.
    pub fn fields(&self) -> impl Iterator<Item = ObjectTypeField> {
        self.0
            .children()
            .filter(|node| node.kind() == SyntaxKind::ObjectTypeField)
            .map(ObjectTypeField)
    }

    /// What it lists, in order: fields, types for other fields, and
    /// spreads.
    pub fn items(&self) -> impl Iterator<Item = ObjectTypeItem> {
        self.0.children().filter_map(|node| match node.kind() {
            SyntaxKind::ObjectTypeField => Some(ObjectTypeItem::Field(ObjectTypeField(node))),
            SyntaxKind::ObjectTypeRest => Some(ObjectTypeItem::Rest(ObjectTypeRest(node))),
            SyntaxKind::ObjectTypeSpread => Some(ObjectTypeItem::Spread(ObjectTypeSpread(node))),
            _ => None,
        })
    }
}

/// What an object type lists.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum ObjectTypeItem {
    /// `name: T`.
    Field(ObjectTypeField),
    /// `[K]: V`.
    Rest(ObjectTypeRest),
    /// `...T`.
    Spread(ObjectTypeSpread),
}

/// `[K]: V` in an object type: the type of every other field whose key is
/// a `K`.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct ObjectTypeRest(SyntaxNode);

impl ObjectTypeRest {
    /// The keys' type.
    pub fn key(&self) -> Option<TypeExpr> {
        self.0.children().find_map(TypeExpr::cast)
    }

    /// The fields' type.
    pub fn ty(&self) -> Option<TypeExpr> {
        self.0.children().filter_map(TypeExpr::cast).nth(1)
    }

    /// Whether it is written with `?`, as in `[80]?: String`: each field
    /// it describes may be absent, even one whose key is a literal.
    pub fn is_optional(&self) -> bool {
        token(&self.0, SyntaxKind::Question).is_some()
    }
}

/// `...T` in an object type: every field of `T`.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct ObjectTypeSpread(SyntaxNode);

impl ObjectTypeSpread {
    /// `T`.
    pub fn ty(&self) -> Option<TypeExpr> {
        self.0.children().find_map(TypeExpr::cast)
    }
}

/// `width: Int` in an object type.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct ObjectTypeField(SyntaxNode);

impl ObjectTypeField {
    /// The field's name.
    pub fn name(&self) -> Option<Name> {
        self.0.children().find_map(Name::cast)
    }

    /// The field's type.
    pub fn ty(&self) -> Option<TypeExpr> {
        self.0.children().find_map(TypeExpr::cast)
    }

    /// Whether it is written `name?: Type`: a field that may be absent.
    pub fn is_optional(&self) -> bool {
        token(&self.0, SyntaxKind::Question).is_some()
    }
}

/// `(Int, String): Int` or `(Int) -> Int`.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct CallableType(SyntaxNode);

impl CallableType {
    /// The parameters' types, in order.
    pub fn params(&self) -> Vec<TypeExpr> {
        self.0
            .children()
            .find(|node| node.kind() == SyntaxKind::ParenType)
            .map(|node| type_list(&node))
            .unwrap_or_default()
    }

    /// The result's type.
    pub fn result(&self) -> Option<TypeExpr> {
        self.0
            .children()
            .filter(|node| node.kind() != SyntaxKind::ParenType)
            .find_map(TypeExpr::cast)
    }

    /// Whether the callable is ordered: written with `->`, not `:`.
    pub fn is_ordered(&self) -> bool {
        token(&self.0, SyntaxKind::Arrow).is_some()
    }

    /// The errors it is written to throw, if they are.
    pub fn throws(&self) -> Option<ThrowsClause> {
        self.0.children().find_map(ThrowsClause::cast)
    }
}

/// `escaping T`: a callable type's parameter that can be stored.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct EscapingType(SyntaxNode);

impl EscapingType {
    /// The `escaping` word.
    pub fn escaping(&self) -> Option<SyntaxToken> {
        token(&self.0, SyntaxKind::Ident)
    }

    /// `T`.
    pub fn inner(&self) -> Option<TypeExpr> {
        self.0.children().find_map(TypeExpr::cast)
    }
}

/// `(T)`, a type in parentheses.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct ParenType(SyntaxNode);

impl ParenType {
    /// The types in the parentheses, which should be one.
    pub fn items(&self) -> Vec<TypeExpr> {
        type_list(&self.0)
    }
}

/// The types in the [`SyntaxKind::TypeList`] that is a child of `node`.
fn type_list(node: &SyntaxNode) -> Vec<TypeExpr> {
    node.children()
        .find(|node| node.kind() == SyntaxKind::TypeList)
        .map(|list| list.children().filter_map(TypeExpr::cast).collect())
        .unwrap_or_default()
}

/// A literal used as a type: a number, perhaps negated, a string, `true`,
/// `false` or `none`.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct LiteralType(SyntaxNode);

impl LiteralType {
    /// The literal's token, unless it is a string.
    pub fn token(&self) -> Option<SyntaxToken> {
        tokens(&self.0).find(|token| !token.kind().is_trivia() && token.kind() != SyntaxKind::Minus)
    }

    /// Whether a `-` negates the number.
    pub fn is_negated(&self) -> bool {
        token(&self.0, SyntaxKind::Minus).is_some()
    }

    /// The string, if the literal is one.
    pub fn string(&self) -> Option<StringExpr> {
        self.0.children().find_map(|node| match Expr::cast(node)? {
            Expr::String(string) => Some(string),
            _ => None,
        })
    }
}

/// `A | B`, a type.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct UnionType(SyntaxNode);

impl UnionType {
    /// The members, in order.
    pub fn members(&self) -> impl Iterator<Item = TypeExpr> {
        self.0.children().filter_map(TypeExpr::cast)
    }
}

/// `type Size = …`: a type declaration.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct TypeDecl(SyntaxNode);

impl TypeDecl {
    /// The `let` that makes it private to its file, if there is one.
    pub fn let_token(&self) -> Option<SyntaxToken> {
        token(&self.0, SyntaxKind::LetKw)
    }

    /// The word `extern`, if it is written: `extern type Handle`, a type
    /// whose values only its host makes, with no meaning written.
    pub fn extern_token(&self) -> Option<SyntaxToken> {
        // Before the name: `extern` after `=` is a type's name.
        let name = self.names().first()?.syntax().text_range().start();
        tokens(&self.0)
            .take_while(|token| token.text_range().start() < name)
            .find(|token| token.kind() == SyntaxKind::Ident && token.text() == "extern")
    }

    /// The quoted provider, if written after `extern`.
    pub fn extern_provider(&self) -> Option<StringExpr> {
        extern_provider(&self.0)
    }

    /// The name declared: one name, or an enum's and a member's, as in
    /// `Toolchain::C`. In a dotted declaration, they come after the
    /// [`prefix`](Self::prefix).
    pub fn names(&self) -> Vec<Name> {
        self.0.children().filter_map(Name::cast).collect()
    }

    /// The names before the name declared, as in `type dev.peios.Version
    /// = …`.
    pub fn prefix(&self) -> Option<DottedPrefix> {
        self.0.children().find_map(DottedPrefix::cast)
    }

    /// Its type parameters, if it has any.
    pub fn type_params(&self) -> Option<TypeParamList> {
        self.0.children().find_map(TypeParamList::cast)
    }

    /// The word, before the type, that says what kind of type it is, if
    /// it is written: `distinct`, `enum` or `implicit`.
    pub fn word(&self, word: &str) -> Option<SyntaxToken> {
        let eq = token(&self.0, SyntaxKind::Eq)?.text_range().end();
        tokens(&self.0)
            .filter(|token| token.text_range().start() >= eq)
            .find(|token| token.kind() == SyntaxKind::Ident && token.text() == word)
    }

    /// The type written, if any.
    pub fn ty(&self) -> Option<TypeExpr> {
        self.0.children().find_map(TypeExpr::cast)
    }

    /// The members of the trait it declares, if it declares one, as in
    /// `type ToString = trait { fn toString(): String }`.
    pub fn trait_members(&self) -> Option<MemberList> {
        self.0.children().find_map(MemberList::cast)
    }
}

/// `{ fn … }`: the members of a trait or of an `impl` block.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct MemberList(SyntaxNode);

impl MemberList {
    fn cast(node: SyntaxNode) -> Option<Self> {
        (node.kind() == SyntaxKind::MemberList).then_some(Self(node))
    }

    /// The definitions, in order.
    pub fn members(&self) -> impl Iterator<Item = FnDef> {
        self.0
            .children()
            .filter(|node| node.kind() == SyntaxKind::FnDef)
            .map(FnDef)
    }

    /// The static values declared in this block, in order.
    pub fn static_values(&self) -> impl Iterator<Item = StaticValue> {
        self.0.children().filter_map(StaticValue::cast)
    }

    /// The underlying node.
    pub fn syntax(&self) -> &SyntaxNode {
        &self.0
    }
}

/// `static name = value` in an `impl`.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct StaticValue(SyntaxNode);

impl StaticValue {
    /// Views a node of this kind as a static value declaration.
    pub fn cast(node: SyntaxNode) -> Option<Self> {
        (node.kind() == SyntaxKind::StaticValue).then_some(Self(node))
    }

    /// The declared name.
    pub fn name(&self) -> Option<Name> {
        self.0.children().find_map(Name::cast)
    }

    /// The initializer, if present.
    pub fn value(&self) -> Option<Expr> {
        self.0.children().find_map(Expr::cast)
    }

    /// The declaration's syntax.
    pub fn syntax(&self) -> &SyntaxNode {
        &self.0
    }
}

/// `impl Trait for Type { … }` or `impl Type { … }`.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct ImplDecl(SyntaxNode);

impl ImplDecl {
    /// The underlying node.
    pub fn syntax(&self) -> &SyntaxNode {
        &self.0
    }

    /// Its type parameters, if it has any.
    pub fn type_params(&self) -> Option<TypeParamList> {
        self.0.children().find_map(TypeParamList::cast)
    }

    /// The word `default`, if it is written: an `impl` that gives way to
    /// an ordinary one wherever both apply.
    pub fn default_token(&self) -> Option<SyntaxToken> {
        self.0
            .children_with_tokens()
            .filter_map(|element| element.into_token())
            .find(|token| !token.kind().is_trivia())
            .filter(|token| token.kind() == SyntaxKind::Ident && token.text() == "default")
    }

    /// The `for` between the trait and the type, if it is written.
    pub fn for_token(&self) -> Option<SyntaxToken> {
        token(&self.0, SyntaxKind::ForKw)
    }

    /// The trait it implements, if it implements one: the type before
    /// `for`.
    pub fn trait_ty(&self) -> Option<TypeExpr> {
        let for_token = self.for_token()?;
        self.0
            .children()
            .filter_map(TypeExpr::cast)
            .find(|ty| ty.syntax().text_range().end() <= for_token.text_range().start())
    }

    /// The type it gives methods to: the type after `for`, or the only one.
    pub fn self_ty(&self) -> Option<TypeExpr> {
        let after = self
            .for_token()
            .map_or(0.into(), |for_token| for_token.text_range().end());
        self.0
            .children()
            .filter_map(TypeExpr::cast)
            .find(|ty| ty.syntax().text_range().start() >= after)
    }

    /// Its methods.
    pub fn members(&self) -> Option<MemberList> {
        self.0.children().find_map(MemberList::cast)
    }
}

/// `<A, B: Bound>`: type parameters.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct TypeParamList(SyntaxNode);

impl TypeParamList {
    fn cast(node: SyntaxNode) -> Option<Self> {
        (node.kind() == SyntaxKind::TypeParamList).then_some(Self(node))
    }

    /// The parameters, in order.
    pub fn params(&self) -> impl Iterator<Item = TypeParam> {
        self.0
            .children()
            .filter(|node| node.kind() == SyntaxKind::TypeParam)
            .map(TypeParam)
    }
}

/// `T` or `T: Bound`: a type parameter.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct TypeParam(SyntaxNode);

impl TypeParam {
    /// Its name.
    pub fn name(&self) -> Option<Name> {
        self.0.children().find_map(Name::cast)
    }

    /// The type it must fit inside, if it is written.
    pub fn bound(&self) -> Option<TypeExpr> {
        self.0.children().find_map(TypeExpr::cast)
    }
}

/// `Toolchain::C`: a member of an enum.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Path(SyntaxNode);

impl Path {
    /// The names joined by `::`, in order: an enum's and its member's.
    /// Names before them joined by dots, as in `util.Toolchain::C`, are
    /// its [`prefix`](Self::prefix).
    pub fn segments(&self) -> Vec<NameRef> {
        let prefix = self.prefix().len();
        self.0
            .children()
            .filter_map(NameRef::cast)
            .skip(prefix)
            .collect()
    }

    /// The names before a dot, in order, as `util` in `util.Version`: each
    /// reads a field of the one before.
    pub fn prefix(&self) -> Vec<NameRef> {
        let mut prefix = Vec::new();
        let mut last: Option<NameRef> = None;
        for element in self.0.children_with_tokens() {
            match element {
                rowan::NodeOrToken::Node(node) => last = NameRef::cast(node),
                rowan::NodeOrToken::Token(token) if token.kind() == SyntaxKind::Dot => {
                    prefix.extend(last.take());
                }
                rowan::NodeOrToken::Token(token) if token.kind() == SyntaxKind::ColonColon => {
                    break;
                }
                rowan::NodeOrToken::Token(_) => {}
            }
        }
        prefix
    }
}

/// `import libs/helpers`, `import join, split as cut from libs/helpers`,
/// `import * from "…"`, or any of these with `export`.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Import(SyntaxNode);

impl Import {
    /// `node` as an import, if it is one.
    pub fn cast(node: SyntaxNode) -> Option<Self> {
        (node.kind() == SyntaxKind::Import).then_some(Self(node))
    }

    /// The word `import` or `export` that starts it.
    ///
    /// # Panics
    ///
    /// If the parser built an import without its word, which it never
    /// does.
    pub fn keyword(&self) -> SyntaxToken {
        first_token(&self.0).expect("an import starts with its word")
    }

    /// Whether it is an `export`, which shares what it imports.
    pub fn is_export(&self) -> bool {
        self.keyword().text() == "export"
    }

    /// The path it names, if it is written.
    pub fn path(&self) -> Option<ImportPath> {
        self.0.children().find_map(ImportPath::cast)
    }

    /// The `*` of `import * from …`, if it is written.
    pub fn star(&self) -> Option<SyntaxToken> {
        token(&self.0, SyntaxKind::Star)
    }

    /// The names it takes from what it names, as in `import join, split
    /// from …`, in order.
    pub fn items(&self) -> Vec<ImportItem> {
        self.0.children().filter_map(ImportItem::cast).collect()
    }

    /// Whether it takes names from what it names, with `from`, rather
    /// than binding what it names.
    pub fn has_from(&self) -> bool {
        tokens(&self.0).any(|token| token.kind() == SyntaxKind::Ident && token.text() == "from")
    }

    /// The name written after `as`, which it binds what it names to, if
    /// any.
    pub fn alias(&self) -> Option<Name> {
        self.0.children().find_map(Name::cast)
    }
}

/// The path an import names: `libs/helpers`, unquoted, or a string, as in
/// `"github.com/gcslib/ppk"` or `"../tools/gen"`.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct ImportPath(SyntaxNode);

impl ImportPath {
    fn cast(node: SyntaxNode) -> Option<Self> {
        (node.kind() == SyntaxKind::ImportPath).then_some(Self(node))
    }

    /// The string, if the path is quoted.
    pub fn string(&self) -> Option<StringExpr> {
        self.0.children().find_map(|node| match Expr::cast(node)? {
            Expr::String(string) => Some(string),
            _ => None,
        })
    }

    /// The path's text as written, if it is not quoted.
    pub fn unquoted(&self) -> Option<String> {
        if self.string().is_some() {
            return None;
        }
        Some(
            tokens(&self.0)
                .filter(|token| !token.kind().is_trivia())
                .map(|token| token.text().to_owned())
                .collect(),
        )
    }
}

/// A name an import takes: `join`, `split as cut`, `build@zlib`, or
/// `Toolchain::*`.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct ImportItem(SyntaxNode);

impl ImportItem {
    fn cast(node: SyntaxNode) -> Option<Self> {
        (node.kind() == SyntaxKind::ImportItem).then_some(Self(node))
    }

    /// The name taken, if it is written.
    pub fn name(&self) -> Option<Name> {
        self.0.children().find_map(Name::cast)
    }

    /// The name it is bound to, written after `as`, if any.
    pub fn alias(&self) -> Option<Name> {
        self.0.children().filter_map(Name::cast).nth(1)
    }

    /// The kind written before `@`, as `build` in `build@zlib`, if any.
    pub fn kind(&self) -> Option<SyntaxToken> {
        let at = token(&self.0, SyntaxKind::At)?;
        tokens(&self.0)
            .take_while(|token| token.text_range().end() <= at.text_range().start())
            .filter(|token| token.kind().is_name())
            .last()
    }

    /// The kind written before `@`, whole, as `build` in `build@zlib` or
    /// `Toolchain::C` in `Toolchain::C@gcc`, if it is written well.
    pub fn kind_text(&self) -> Option<String> {
        let at = token(&self.0, SyntaxKind::At)?.text_range().start();
        let parts: Vec<String> = tokens(&self.0)
            .take_while(|token| token.text_range().end() <= at)
            .filter(|token| token.kind().is_name())
            .map(|token| token_name(&token))
            .collect::<Option<_>>()?;
        (!parts.is_empty()).then(|| parts.join("::"))
    }

    /// The key a definition of a kind it takes is named by, as
    /// [`kinded_key`] makes it, if it takes one.
    pub fn key(&self) -> Option<String> {
        Some(kinded_key(&self.kind_text()?, &self.name()?.text()?))
    }

    /// The `::*` that takes every member of an enum, as in `Toolchain::*`,
    /// if it is written.
    pub fn members(&self) -> Option<SyntaxToken> {
        token(&self.0, SyntaxKind::Star)
    }
}

/// `dev.peios.`: the names before a dotted declaration's own, each of which
/// names an object the declaration is a field of.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct DottedPrefix(SyntaxNode);

impl DottedPrefix {
    fn cast(node: SyntaxNode) -> Option<Self> {
        (node.kind() == SyntaxKind::DottedPrefix).then_some(Self(node))
    }

    /// The names, in order.
    pub fn names(&self) -> Vec<Name> {
        self.0.children().filter_map(Name::cast).collect()
    }
}

/// `List<Int>` or `f<Int>`: a name given types.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct GenericExpr(SyntaxNode);

impl GenericExpr {
    /// What is given types: a name or a path.
    pub fn target(&self) -> Option<Expr> {
        self.0.children().find_map(Expr::cast)
    }

    /// The types given, in order.
    pub fn args(&self) -> Vec<TypeExpr> {
        type_list(&self.0)
    }
}

/// `Version{ "1.3" }`: a value of a named type, made from a block.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct ConstructExpr(SyntaxNode);

impl ConstructExpr {
    /// The type: a name, a path, or a name given types.
    pub fn target(&self) -> Option<Expr> {
        self.0.children().find_map(|node| match Expr::cast(node)? {
            Expr::Block(_) => None,
            expr => Some(expr),
        })
    }

    /// The block.
    pub fn block(&self) -> Option<BlockExpr> {
        self.0.children().find_map(|node| match Expr::cast(node)? {
            Expr::Block(block) => Some(block),
            _ => None,
        })
    }
}

/// `type T`: a type written as a value.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct TypeValue(SyntaxNode);

impl TypeValue {
    /// The type.
    pub fn ty(&self) -> Option<TypeExpr> {
        self.0.children().find_map(TypeExpr::cast)
    }
}

/// `typeof x`, as an expression.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct TypeofExpr(SyntaxNode);

impl TypeofExpr {
    /// The expression whose type it is.
    pub fn operand(&self) -> Option<Expr> {
        self.0.children().find_map(Expr::cast)
    }
}

/// `typeof x`, as a type.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct TypeofType(SyntaxNode);

impl TypeofType {
    /// The expression whose type it is.
    pub fn operand(&self) -> Option<Expr> {
        self.0.children().find_map(Expr::cast)
    }
}

/// `(x: Int)`: an expression given a type it fits.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct AscribeExpr(SyntaxNode);

impl AscribeExpr {
    /// The expression.
    pub fn expr(&self) -> Option<Expr> {
        self.0.children().find_map(Expr::cast)
    }

    /// The type.
    pub fn ty(&self) -> Option<TypeExpr> {
        let colon = token(&self.0, SyntaxKind::Colon)?.text_range().end();
        self.0
            .children()
            .filter(|node| node.text_range().start() >= colon)
            .find_map(TypeExpr::cast)
    }
}

/// `[80]`: the key of a field declared with one.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct KeyName(SyntaxNode);

impl KeyName {
    /// The key.
    pub fn expr(&self) -> Option<Expr> {
        self.0.children().find_map(Expr::cast)
    }
}

/// `$name` or `$(expression)`: a field's name computed from a string.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct ComputedName(SyntaxNode);

impl ComputedName {
    fn cast(node: SyntaxNode) -> Option<Self> {
        (node.kind() == SyntaxKind::ComputedName).then_some(Self(node))
    }

    /// The string: a name, or an expression in parentheses.
    pub fn expr(&self) -> Option<Expr> {
        self.0.children().find_map(Expr::cast)
    }
}

/// The node's own tokens, not those of its children.
fn tokens(node: &SyntaxNode) -> impl Iterator<Item = SyntaxToken> {
    node.children_with_tokens()
        .filter_map(rowan::NodeOrToken::into_token)
}

fn first_token(node: &SyntaxNode) -> Option<SyntaxToken> {
    tokens(node).find(|token| !token.kind().is_trivia())
}

fn token(node: &SyntaxNode, kind: SyntaxKind) -> Option<SyntaxToken> {
    tokens(node).find(|token| token.kind() == kind)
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

syntax_accessors!(
    Root,
    Binding,
    Assignment,
    Spread,
    ExprStmt,
    Name,
    NameRef,
    TypeAnnotation,
    Literal,
    ParenExpr,
    BlockExpr,
    FieldExpr,
    PrefixExpr,
    BinaryExpr,
    ComparisonExpr,
    StringExpr,
    Interpolation,
    IfExpr,
    IsExpr,
    LiteralType,
    UnionType,
    OptionalType,
    GenericType,
    TupleType,
    ObjectType,
    ObjectTypeField,
    CallableType,
    ParenType,
    ListExpr,
    IndexExpr,
    RangeExpr,
    MatchExpr,
    MatchArm,
    WhileExpr,
    ForExpr,
    BreakExpr,
    ContinueExpr,
    ObjectPattern,
    ListPattern,
    RestPattern,
    FnDef,
    ParamList,
    Param,
    CallExpr,
    ArgList,
    NamedArg,
    LambdaExpr,
    ReturnExpr,
    ThisExpr,
    TypeDecl,
    TypeParamList,
    TypeParam,
    Path,
    GenericExpr,
    ConstructExpr,
    TypeValue,
    TypeofExpr,
    TypeofType,
    AscribeExpr,
    ObjectTypeRest,
    ObjectTypeSpread,
    KeyName,
    ComputedName,
    ThrowExpr,
    AbortExpr,
    TryExpr,
    CatchClause,
    AssertExpr,
    ThrowsClause,
    Import,
    ImportPath,
    ImportItem,
    DottedPrefix,
    KindDef,
    KindedDef,
    PropertyDecl,
    PropertyUse,
    KindedName,
    KindedField
);
