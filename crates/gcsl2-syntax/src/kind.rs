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
    IfKw,
    ElseKw,
    ForKw,
    InKw,
    WhileKw,
    MatchKw,
    BreakKw,
    ContinueKw,
    IsKw,
    NoneKw,
    FnKw,
    ReturnKw,
    ThisKw,
    TypeofKw,
    TryKw,
    CatchKw,
    ThrowKw,
    AbortKw,
    AssertKw,
    Ident,
    /// A name in backticks, such as `` `rust-1.83` ``.
    QuotedIdent,
    /// The name directly before a string's opening quotes, as in `r"…"`.
    StringTag,
    /// The quotes that open a string.
    StringOpen,
    /// Text inside a string, as written.
    StringContent,
    /// The quotes that close a string.
    StringClose,
    /// The `{` that opens an interpolation in a string.
    InterpOpen,
    /// The `}` that closes an interpolation in a string.
    InterpClose,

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
    ColonColon,
    PlusEq,
    MinusEq,
    StarEq,
    Star2Eq,
    SlashEq,
    Slash2Eq,
    PercentEq,
    Dot,
    Dot2,
    Dot2Eq,
    Dot3,
    Pipe,
    FatArrow,
    /// `->`, which marks a callable that may have effects.
    Arrow,
    /// `?`, after a type: `Int?`.
    Question,
    /// `?.`, which reads a field unless the value is `none`.
    QuestionDot,
    /// `??`, which gives a default for `none`.
    Question2,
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
    /// `@`, between a kind and a definition's name, as in `build@zlib`.
    At,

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
    /// A statement that registers an expression for block exit.
    DeferStmt,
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
    /// A string, with its tag and interpolations.
    StringExpr,
    /// `{expression}` in a string.
    Interpolation,
    /// `[a, b, ...rest]`.
    ListExpr,
    /// `xs[i]` or `xs[1..3]`.
    IndexExpr,
    /// `a..b` or `a..=b`, either end of which can be left out in a slice.
    RangeExpr,
    /// `if c { … } else { … }`.
    IfExpr,
    /// `while c { … }`.
    WhileExpr,
    /// `for x in xs { … }`.
    ForExpr,
    /// `match x { … }`.
    MatchExpr,
    /// `Int => …` in a `match`.
    MatchArm,
    BreakExpr,
    ContinueExpr,
    /// `x is T`.
    IsExpr,
    /// `A | B`, a type.
    UnionType,
    /// A literal used as a type, such as `"debug"` or `1`.
    LiteralType,
    /// `{ name; version }`, a pattern.
    ObjectPattern,
    /// `[first, ...rest]`, a pattern.
    ListPattern,
    /// `...rest` in a list pattern.
    RestPattern,
    /// `T?`, a type.
    OptionalType,
    /// `List<T>`: a type's name and the types it is given.
    GenericType,
    /// `[A, B]`, a tuple type.
    TupleType,
    /// `{ width: Int; height: Int }`, an object type.
    ObjectType,
    /// `width: Int` in an object type.
    ObjectTypeField,
    /// `(Int): Int` or `(Int) -> Int`, a callable type.
    CallableType,
    /// `(T)`, a type in parentheses.
    ParenType,
    /// `escaping (Int): Int`, a callable type's parameter that can be
    /// stored.
    EscapingType,
    /// Types separated by `,`, in `<…>` or in a callable type's `(…)`.
    TypeList,
    /// `f(a, b)`: a call.
    CallExpr,
    /// `(a, name = b, ...rest)`: a call's arguments.
    ArgList,
    /// `name = value` among a call's arguments.
    NamedArg,
    /// `x => x * 2` or `(a, b) => { … }`.
    LambdaExpr,
    /// `(a: Int, b: Int = 1)`: the parameters of a definition or lambda.
    ParamList,
    /// One parameter.
    Param,
    /// `fn name(params): Type { … }`.
    FnDef,
    ExternProvider,
    /// `return value`.
    ReturnExpr,
    /// `this`.
    ThisExpr,
    /// `type Size = …`, perhaps after `let`.
    TypeDecl,
    /// `<A, B: Bound>`, after a type's or a definition's name.
    TypeParamList,
    TypeParam,
    /// `Toolchain::C`.
    Path,
    /// `List<Int>` or `f<Int>` as an expression.
    GenericExpr,
    /// `Version{ "1.3" }`.
    ConstructExpr,
    /// `type { width: Int }` as an expression.
    TypeValue,
    /// `typeof x` as an expression.
    TypeofExpr,
    /// `typeof x` as a type.
    TypeofType,
    /// `(x: Int)`.
    AscribeExpr,
    /// `[String]: Int` in an object type.
    ObjectTypeRest,
    /// `...T` in an object type.
    ObjectTypeSpread,
    /// `[80]`, a field's key in a declaration.
    KeyName,
    /// `$name`, a field's name computed from a string.
    ComputedName,
    /// `{ fn … }`: the members of a trait or of an `impl` block.
    MemberList,
    StaticValue,
    /// `impl Trait for Type { … }` or `impl Type { … }`.
    ImplDecl,
    /// `throw error`, perhaps `from` a cause.
    ThrowExpr,
    AbortExpr,
    /// `try value`, perhaps with a `catch`.
    TryExpr,
    /// `parallel { name = value; run() }`.
    ParallelExpr,
    /// `catch fallback`, or `catch err { arms }`, after a `try`'s value.
    CatchClause,
    /// `assert condition`, perhaps with a message after a comma.
    AssertExpr,
    /// `throws Error::Parse`, after a definition's or a callable type's
    /// result.
    ThrowsClause,
    /// `import libs/helpers`, `import join from libs/helpers` or the same
    /// with `export`.
    Import,
    /// The path an `import` or `export` names: `libs/helpers` or
    /// `"github.com/gcslib/ppk"`.
    ImportPath,
    /// A name an `import` takes from what it names, as in `split as cut`.
    ImportItem,
    /// `dev.peios.`: the names before a dotted declaration's own.
    DottedPrefix,
    /// `defkind test<R>(name: String, body: () -> R) -> R { … }`, perhaps
    /// after `let`.
    KindDef,
    /// `test boots() { … }` or `Toolchain::C gcc() { … }`: a definition
    /// written with its kind, perhaps after `let`.
    KindedDef,
    /// `property timeout(seconds: Int)` or `property repeated tag(name:
    /// String)`, perhaps after `let`.
    PropertyDecl,
    /// `#[timeout(30)]` or `#[slow]` before a declaration.
    PropertyUse,
    /// `test@boots` or `Toolchain::C@gcc`: a definition of a kind, named.
    KindedName,
    /// `lib.test@boots`: a definition of a kind, read from an object.
    KindedField,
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
            K::IfKw => "`if`",
            K::ElseKw => "`else`",
            K::ForKw => "`for`",
            K::InKw => "`in`",
            K::WhileKw => "`while`",
            K::MatchKw => "`match`",
            K::BreakKw => "`break`",
            K::ContinueKw => "`continue`",
            K::IsKw => "`is`",
            K::NoneKw => "`none`",
            K::FnKw => "`fn`",
            K::ReturnKw => "`return`",
            K::ThisKw => "`this`",
            K::TypeofKw => "`typeof`",
            K::TryKw => "`try`",
            K::CatchKw => "`catch`",
            K::ThrowKw => "`throw`",
            K::AbortKw => "`abort`",
            K::AssertKw => "`assert`",
            K::Ident | K::QuotedIdent => "a name",
            K::StringTag => "a string's tag",
            K::StringOpen | K::StringContent => "a string",
            K::StringClose => "the end of a string",
            K::InterpOpen => "`{`",
            K::InterpClose => "`}`",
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
            K::ColonColon => "`::`",
            K::PlusEq => "`+=`",
            K::MinusEq => "`-=`",
            K::StarEq => "`*=`",
            K::Star2Eq => "`**=`",
            K::SlashEq => "`/=`",
            K::Slash2Eq => "`//=`",
            K::PercentEq => "`%=`",
            K::Dot => "`.`",
            K::Dot2 => "`..`",
            K::Dot2Eq => "`..=`",
            K::Dot3 => "`...`",
            K::Pipe => "`|`",
            K::FatArrow => "`=>`",
            K::Arrow => "`->`",
            K::Question => "`?`",
            K::QuestionDot => "`?.`",
            K::Question2 => "`??`",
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
            K::At => "`@`",
            K::ErrorToken => "an unknown character",
            K::Eof => "the end of the input",
            K::Root
            | K::Binding
            | K::Assignment
            | K::Spread
            | K::ExprStmt
            | K::DeferStmt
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
            | K::StringExpr
            | K::Interpolation
            | K::ListExpr
            | K::IndexExpr
            | K::RangeExpr
            | K::IfExpr
            | K::WhileExpr
            | K::ForExpr
            | K::MatchExpr
            | K::MatchArm
            | K::BreakExpr
            | K::ContinueExpr
            | K::IsExpr
            | K::CallExpr
            | K::LambdaExpr
            | K::ReturnExpr
            | K::ThisExpr
            | K::Path
            | K::GenericExpr
            | K::ConstructExpr
            | K::TypeValue
            | K::TypeofExpr
            | K::AscribeExpr
            | K::KeyName
            | K::ComputedName
            | K::Error => "an expression",
            K::UnionType
            | K::LiteralType
            | K::OptionalType
            | K::GenericType
            | K::TupleType
            | K::ObjectType
            | K::ObjectTypeField
            | K::CallableType
            | K::ParenType
            | K::EscapingType
            | K::TypeList
            | K::TypeofType
            | K::ObjectTypeRest
            | K::ObjectTypeSpread => "a type",
            K::TypeDecl => "a type declaration",
            K::MemberList => "members",
            K::StaticValue => "static value",
            K::ImplDecl => "an `impl` block",
            K::ThrowExpr => "a `throw`",
            K::AbortExpr => "an `abort`",
            K::TryExpr => "a `try`",
            K::ParallelExpr => "a `parallel` block",
            K::CatchClause => "a `catch`",
            K::AssertExpr => "an `assert`",
            K::ThrowsClause => "a `throws` clause",
            K::TypeParamList | K::TypeParam => "type parameters",
            K::ObjectPattern | K::ListPattern | K::RestPattern => "a pattern",
            K::ArgList | K::NamedArg => "arguments",
            K::ParamList | K::Param => "parameters",
            K::FnDef => "a definition",
            K::ExternProvider => "an extern provider",
            K::Import | K::ImportItem => "an `import`",
            K::ImportPath => "a path",
            K::DottedPrefix => "a name",
            K::KindDef => "a `defkind`",
            K::KindedDef => "a definition",
            K::PropertyDecl => "a property declaration",
            K::PropertyUse => "a property",
            K::KindedName | K::KindedField => "a definition's name",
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
/// Where a node is in its tree, which finds it again in any root of the
/// same tree: unlike a node, it can be sent between threads.
pub type SyntaxNodePtr = rowan::ast::SyntaxNodePtr<Lang>;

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
