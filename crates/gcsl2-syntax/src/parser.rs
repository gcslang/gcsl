//! Building a syntax tree from tokens.
//!
//! The parser always produces a tree that holds every token of the input,
//! whatever errors it finds. It reports each error once, wraps text it
//! cannot make sense of in [`SyntaxKind::Error`] nodes, and carries on, so
//! that later stages and tools see as much of the program as possible.
//!
//! # Statements
//!
//! A file, like a block, is a sequence of statements, separated by `;` or
//! by line breaks. A line break ends a statement unless the statement
//! clearly goes on:
//!
//! - the line ends with something that needs more, such as an operator;
//! - the next line starts with something that cannot start a statement,
//!   such as `*` or `.`;
//! - the line break is inside `(` or `[`;
//! - or the line ends with `\`.
//!
//! `+` and `-` are the exception to the second rule: a line starting with
//! either starts a new statement, because `-` can start one, as a negation,
//! and `+` behaves the same way for consistency. Inside `{`, line breaks
//! separate statements again.
//!
//! A line that ends with `.`, `?.` or `::` does not go on, wherever it is,
//! inside `(` and `[` too: the name on the next line is never the one the
//! dot reads. A chain is written with the dot at the start of each line:
//!
//! ```text
//! packages
//!     .filter(p => p.enabled)
//!     .map(p => p.name)
//! ```
//!
//! So `obj.`, typed above a line that is already there, is a field access
//! whose name is missing, for an editor to complete, and the line after it
//! is left as it was. The error is reported once, with a fix that moves the
//! dot to the start of the next line, if that line starts with what could
//! be the name. Inside a bracket, the next line then starts the next item,
//! and a missing `,` or closer before it is not reported too.
//!
//! # Expressions
//!
//! Expressions are parsed by precedence climbing. From loosest to tightest:
//!
//! | Operators                      | Grouping                          |
//! |--------------------------------|-----------------------------------|
//! | `or`                           | left                              |
//! | `and`                          | left                              |
//! | `not`                          |                                   |
//! | `==` `!=` `<` `<=` `>` `>=`    | chains of one direction           |
//! | `in` `not in` `is`             | none                              |
//! | `|`, between types as values   | left                              |
//! | `??`                           | right                             |
//! | `..` `..=`                     | none                              |
//! | `+` `-`                        | left                              |
//! | `*` `/` `//` `%`               | left                              |
//! | unary `-`                      |                                   |
//! | `**`                           | right                             |
//! | `.` and `?.`, `[i]`, `f(…)`     | left                              |
//!
//! `**` binds tighter than a unary `-` on its left, so `-2 ** 2` is
//! `-(2 ** 2)`, and its right operand may itself be negated: `2 ** -1`.
//! `not` binds looser than comparisons, so `not a == b` is `not (a == b)`.
//!
//! Comparisons form one node, however many there are: `0 <= i < n` is a
//! chain of two. Only orderings pointing one way chain; see
//! [`CompareOp::chains_with`]. `in`, `not in` and `is` chain with nothing.
//!
//! Operators that group to the left and bind equally form one node too:
//! `a + b - c` is one node of three operands, which means `(a + b) - c`.
//! So a chain of them nests one level however long it is, as generated
//! code can make it, and no stage recurses along it.
//!
//! A `<` that touches a name, with a `>` that closes it on the same line,
//! gives the name types: `List<Int>`, `f<Int>(x)`. A binary operator needs
//! spaces, so this never takes a comparison's place. A name, a path such as
//! `Toolchain::C`, or a name given types, followed on its line by a block,
//! makes a value of that type: `Version{ "1.3" }`.
//!
//! A range's `..` needs no spaces, as in `0..n`. Inside an index's
//! brackets, either end of a range can be left out: `xs[2..]`, `xs[..2]`.
//!
//! # Recovery
//!
//! In an editor, code is unfinished most of the time: `f(` has been typed
//! and its `)` not yet. An unfinished construct loses at most itself: the
//! statements and declarations after it parse as they would if it were
//! finished, so a tool still sees the rest of the file. Recovery only
//! changes what happens once an error has been found, and input with no
//! error parses as it would without it. It rests on these:
//!
//! - **What closes what.** Before parsing, [`Brackets`] matches the
//!   brackets as a stack, as the lexer has matched each interpolation
//!   already, and finds which no token closes.
//! - **A closer that belongs to an enclosing bracket** ends the brackets
//!   inside that one, with an error, and is left for the bracket it closes.
//!   It is never skipped to find the inner one's closer, which took the
//!   rest of the file. `>` is an operator too, so it ends nothing it does
//!   not close.
//! - **A line that starts a declaration** ends a `(`, `[`, `<` or
//!   interpolation it is in: `fn`, `let`, `mut`, `static fn`, and `type`,
//!   `extern`, `impl`, `import` and `export` where they start one. None
//!   can be part of an expression, so such a line is an error there.
//!   Where an operand or a field's name is expected, such a line is left
//!   for the declaration, so `let y = 1 +`, `obj.` or `x =` at the end of
//!   a line loses only itself.
//! - **Indentation**, which means nothing in correct code, is evidence of
//!   where a bracket that nothing closes should have ended: a line indented
//!   no deeper than the line the bracket opened on ends it. Only a bracket
//!   the first pass found unclosed is ended this way, so it can change
//!   nothing in input whose brackets all close.
//! - **An interpolation the lexer closes** is followed by its string's
//!   text, so only its own closer ends it: the brackets outside it do not
//!   count inside it.
//! - **A string never closed** is ended at the end of its line by the
//!   lexer; see [`crate::lexer`].
//!
//! Each error is reported once, where the missing thing was expected: at
//! the token found instead, if it is on the line, and otherwise at the end
//! of the line, as `obj.` with nothing after it is. A bracket, definition
//! or binding reported unfinished at the end of its line is not reported
//! again for the contents, body or value it has yet to have. Text skipped
//! after an error passes over a bracket to its closer, but the rest of a
//! statement skipped stops at the end of its line inside a bracket that
//! nothing closes.
//!
//! A `}` meant for an outer block can still close an inner one left open,
//! as in a `match` whose last arm is unfinished: the brackets then balance,
//! so neither the first pass nor indentation can tell. The outer block is
//! then the one reported unclosed, and a line indented as a declaration
//! after it ends it, so the declarations after it are kept.

use std::cell::Cell;

use gcsl2_diagnostics::{Applicability, Diagnostic, Edit, FileId, Span};
use langwright_syntax::{Builder, Input, Production};
use rowan::{TextRange, TextSize};

use crate::SyntaxKind;
use crate::ast::CompareOp;
use crate::lexer::Token;
use crate::literal::parse_number;
use crate::name::{QuotedNameError, text as name_text};
use crate::string::check_text;

/// How deeply expressions may nest: blocks, parentheses, operators and
/// their operands all count. Deeper input is refused with a diagnostic,
/// which bounds the recursion of every stage that walks a tree.
pub const MAX_NESTING: u32 = 512;

/// How much of the stack parsing takes at most, whatever the input: two
/// kibibytes for each level of nesting [`MAX_NESTING`] allows, which is a
/// mebibyte, half of a thread's two unless it is made larger.
///
/// The parser recurses as expressions nest, and the frames of the
/// functions it recurses through are as large as everything each does
/// needs, and, once optimized, everything inlined into it does. So none of
/// them makes a diagnostic itself: the parser makes each in a function
/// that is never inlined. A level of the deepest nesting then took 1.5 KiB
/// without optimizations and 0.8 KiB with them, where it had taken 3.7 KiB
/// and 4.1 KiB, and 512 levels of the latter overflowed a thread of two
/// mebibytes. A test parses each kind of nesting, to the limit and past
/// it, on a thread of this size, in a build without optimizations and in
/// one with them.
pub const PARSE_STACK: usize = MAX_NESTING as usize * 2048;

pub(crate) fn parse(file: FileId, text: &str, tokens: &[Token]) -> crate::Parse {
    let mut parser = Parser {
        file,
        text,
        tokens: Input::new(tokens),
        offset: 0,
        builder: Builder::new(text),
        diagnostics: Vec::new(),
        depth: 0,
        brackets: Brackets::match_up(text, tokens),
        open: [0; CLOSERS.len()],
        closer: None,
        unclosed_indent: None,
        indent_read: Cell::new(None),
        break_read: Cell::new(None),
        lines_matter: true,
        no_block: false,
        in_index: false,
        too_deep: false,
        type_args: TypeArgs::default(),
        // Nothing read yet: no token is between the two.
        names_read: (1, 0, false),
        dot_left: None,
        properties: None,
        has_properties: false,
        imports: 0,
    };
    parser.check_backslashes();
    parser.root();
    crate::Parse {
        green: parser.builder.finish(),
        diagnostics: parser.diagnostics,
        too_deep: parser.too_deep,
        has_properties: parser.has_properties,
        import_limit: parser.imports,
    }
}

/// Where a definition is written, which decides how its head is read.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum FnMode {
    /// A definition, which needs a body.
    Definition,
    /// A trait's member, whose body, if it has one, is a default method.
    TraitMember,
    /// An `extern fn`, which has no body.
    Extern,
    /// A `defkind`, which needs a body.
    Kind,
    /// A definition written with its kind, `test boots() { … }`, which
    /// needs a body.
    Kinded,
    /// A trait's member written with its kind, whose body is optional.
    KindedMember,
}

impl FnMode {
    /// The node a definition of this mode is.
    fn node(self) -> SyntaxKind {
        match self {
            FnMode::Definition | FnMode::TraitMember | FnMode::Extern => SyntaxKind::FnDef,
            FnMode::Kind => SyntaxKind::KindDef,
            FnMode::Kinded | FnMode::KindedMember => SyntaxKind::KindedDef,
        }
    }

    /// Whether a definition of this mode needs a body.
    fn needs_body(self) -> bool {
        matches!(self, FnMode::Definition | FnMode::Kind | FnMode::Kinded)
    }
}

/// What the word `extern` starts.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Extern {
    /// `extern fn`.
    Fn,
    /// `extern type`.
    Type,
    /// A quoted provider with no declaration after it yet.
    Incomplete,
}

struct Parser<'t> {
    file: FileId,
    text: &'t str,
    tokens: Input<&'t [Token]>,
    /// Where that token starts.
    offset: u32,
    builder: Builder<'t>,
    diagnostics: Vec<Diagnostic>,
    /// How many expressions enclose the one being parsed.
    depth: u32,
    /// Which bracket closes which, as a first pass over the tokens found.
    brackets: Brackets,
    /// How many brackets are open, by the kind that closes them, as
    /// [`CLOSERS`] lists them.
    open: [u32; CLOSERS.len()],
    /// The bracket that closes the innermost one open, if any.
    closer: Option<SyntaxKind>,
    /// If nothing closes the innermost bracket open, the indentation of
    /// its line.
    unclosed_indent: Option<u32>,
    /// The indentation [`Parser::line_indent`] last read, and the offset of
    /// the token it read it for.
    indent_read: Cell<Option<(u32, u32)>>,
    /// What [`Parser::line_break_before`] last read, and the index of the
    /// token it read it for: the trivia before a token can be long, and
    /// many brackets left open can each ask of the same token.
    break_read: Cell<Option<(usize, bool)>>,
    /// Whether a line break can end what is being parsed: true at the top
    /// level and inside `{`, false inside `(`.
    lines_matter: bool,
    /// Whether the input has been found to nest too deeply, after which
    /// the parser stops and takes the rest of the input as an error.
    too_deep: bool,
    /// Whether a `{` cannot start an operand, because it starts the body
    /// of the `if`, `for`, `while` or `match` whose condition is being
    /// parsed. Brackets lift this inside them.
    no_block: bool,
    /// Whether a range can leave out its end, because it is directly inside
    /// an index's brackets.
    in_index: bool,
    /// What `type_args_follow` last read.
    type_args: TypeArgs,
    /// What `names_listed` last read: from which token, to the token that
    /// ended the reading, and whether that was a `from`. A reading that
    /// starts between the two ends there too.
    names_read: (usize, usize, bool),
    /// The token that starts the line after a `.`, `?.` or `::` that ends
    /// its line without a name, by its index. The dot's error covers a
    /// `,` or closer missing before it.
    dot_left: Option<usize>,
    /// Where the properties written before the declaration about to be
    /// parsed start, if there are any: its node starts there, so that they
    /// are its first children. See [`Parser::start_declaration`].
    properties: Option<rowan::Checkpoint>,
    has_properties: bool,
    imports: u32,
}

/// What [`Parser::read_type_args`] found: for each `<` it passed, whether
/// a `>` closes it. Which bracket closes a `<`, if any, depends on the
/// tokens alone, so what it found holds wherever the parser is.
#[derive(Default)]
struct TypeArgs {
    /// Each `<` passed, by its token's index, in order, and whether a `>`
    /// closes it.
    opens: Vec<(usize, bool)>,
    /// The brackets open where the reading is, innermost last, each with
    /// its place in `opens` if it is a `<`.
    open: Vec<Option<usize>>,
}

/// The tokens that close a bracket the parser opens, each at its place in
/// [`Parser::open`]. `>` closes the types given to a name, as in
/// `List<Int>`.
const CLOSERS: [SyntaxKind; 5] = [
    SyntaxKind::RParen,
    SyntaxKind::RBracket,
    SyntaxKind::RBrace,
    SyntaxKind::InterpClose,
    SyntaxKind::Gt,
];

/// Where `closer` is in [`CLOSERS`].
fn closer_slot(closer: SyntaxKind) -> Option<usize> {
    CLOSERS.iter().position(|&kind| kind == closer)
}

/// The token that closes the bracket `opening` opens.
fn closer_of(opening: SyntaxKind) -> SyntaxKind {
    match opening {
        SyntaxKind::LParen => SyntaxKind::RParen,
        SyntaxKind::LBracket => SyntaxKind::RBracket,
        SyntaxKind::LBrace => SyntaxKind::RBrace,
        _ => SyntaxKind::InterpClose,
    }
}

/// What a first pass over the tokens finds of their brackets: which token
/// closes each, and which are never closed.
///
/// A closing bracket closes the innermost open one if it is of its kind,
/// and otherwise the innermost open one that is, which leaves those inside
/// that one unclosed. A closing bracket of a kind that none open closes
/// nothing. The lexer has matched each interpolation already, so a bracket
/// inside one closes nothing outside it. `<` is not matched here: what
/// closes it depends on where it is, and [`Parser::read_type_args`] finds
/// it.
///
/// Error-free input closes every bracket it opens, so recovery that waits
/// for an unclosed bracket never changes how such input parses.
struct Brackets {
    /// For each token that opens a bracket, the index of the token that
    /// closes it, if one does; for every other token, `u32::MAX`.
    closes: Vec<u32>,
    /// Each bracket that nothing closes, by the offset of the token that
    /// opens it, in order, with the indentation of its line.
    unclosed: Vec<(u32, u32)>,
}

impl Brackets {
    fn match_up(text: &str, tokens: &[Token]) -> Self {
        let mut closes = vec![u32::MAX; tokens.len()];
        let mut unclosed = Vec::new();
        // The brackets open, innermost last: each one's token's index and
        // offset, the indentation of its line, and what closes it.
        let mut open: Vec<(usize, u32, u32, SyntaxKind)> = Vec::new();
        // How many of each are open, since the innermost interpolation;
        // and how many were, outside each interpolation open.
        let mut counts = [0u32; CLOSERS.len()];
        let mut outside = Vec::new();
        let mut offset = 0u32;
        let mut line_start = 0u32;
        // The indentation of the line `line_start` starts, once a bracket
        // on it needs it: so each line's is worked out once at most.
        let mut line_indent = None;
        for (index, token) in tokens.iter().enumerate() {
            let start = offset;
            offset += token.len;
            match token.kind {
                SyntaxKind::Whitespace | SyntaxKind::StringContent => {
                    let piece = &text[start as usize..offset as usize];
                    if let Some(at) = piece.rfind(['\n', '\r']) {
                        line_start = start + u32::try_from(at).expect("within the text") + 1;
                        line_indent = None;
                    }
                }
                kind if is_opening(kind) => {
                    let closer = closer_of(kind);
                    if kind == SyntaxKind::InterpOpen {
                        outside.push(std::mem::take(&mut counts));
                    }
                    let indent = *line_indent.get_or_insert_with(|| indentation(text, line_start));
                    open.push((index, start, indent, closer));
                    counts[closer_slot(closer).expect("a closer")] += 1;
                }
                kind if is_closing(kind) => {
                    let slot = closer_slot(kind).expect("a closer");
                    if counts[slot] == 0 {
                        continue;
                    }
                    while let Some((at, start, indent, closer)) = open.pop() {
                        counts[closer_slot(closer).expect("a closer")] -= 1;
                        if closer == kind {
                            closes[at] = u32::try_from(index).expect("fewer tokens than bytes");
                            break;
                        }
                        unclosed.push((start, indent));
                    }
                    if kind == SyntaxKind::InterpClose {
                        counts = outside.pop().expect("an interpolation is open");
                    }
                }
                _ => {}
            }
        }
        for (_, start, indent, _) in open {
            unclosed.push((start, indent));
        }
        unclosed.sort_unstable();
        Self { closes, unclosed }
    }

    /// The index of the token that closes the bracket token `index` opens,
    /// if one does.
    fn closer_of(&self, index: usize) -> Option<usize> {
        self.closes
            .get(index)
            .filter(|&&at| at != u32::MAX)
            .map(|&at| at as usize)
    }

    /// The indentation of the line of the bracket opened at `offset`, if
    /// nothing closes it.
    fn unclosed_at(&self, offset: u32) -> Option<u32> {
        self.unclosed
            .binary_search_by_key(&offset, |&(start, _)| start)
            .ok()
            .map(|at| self.unclosed[at].1)
    }
}

/// The indentation of the line that starts at `line_start`: how many
/// characters of space start it, a tab counting one, as a space does.
fn indentation(text: &str, line_start: u32) -> u32 {
    let indent = text[line_start as usize..]
        .chars()
        .take_while(|&c| c.is_whitespace() && c != '\n' && c != '\r')
        .count();
    u32::try_from(indent).expect("fewer characters than bytes")
}

/// A significant token ahead of the parser, as [`Parser::ahead`] reads
/// them.
#[derive(Clone, Copy)]
struct Ahead {
    kind: SyntaxKind,
    /// Whether it directly follows the token before it, with nothing
    /// between them.
    glued: bool,
    /// Whether it is on the line of the significant token before it.
    same_line: bool,
}

/// An infix operator's binding power on each side.
fn infix_power(kind: SyntaxKind) -> Option<(u8, u8)> {
    use SyntaxKind as K;
    Some(match kind {
        K::OrKw => (1, 2),
        K::AndKw => (3, 4),
        _ if is_comparison(kind) => COMPARISON_POWER,
        K::IsKw | K::InKw => COMPARISON_POWER,
        K::Pipe => (8, 9),
        K::Question2 => (10, 9),
        K::Dot2 | K::Dot2Eq => RANGE_POWER,
        K::Plus | K::Minus => (13, 14),
        K::Star | K::Slash | K::Slash2 | K::Percent => (15, 16),
        K::Star2 => (19, 18),
        _ => return None,
    })
}

/// The diagnostic for `next` following `before` in a chain they cannot
/// form.
fn bad_chain(before: (CompareOp, Span), next: (CompareOp, Span)) -> Diagnostic {
    let (before_op, before_span) = before;
    let (next_op, next_span) = next;
    let message = match [before_op, next_op].into_iter().find(|op| op.is_equality()) {
        Some(equality) => format!("`{}` cannot be part of a chain", equality.symbol()),
        None => format!(
            "`{}` and `{}` point opposite ways, so they cannot be chained",
            before_op.symbol(),
            next_op.symbol()
        ),
    };
    Diagnostic::error(message, next_span)
        .with_label(before_span, "chained to this")
        .with_note("only comparisons that all point one way chain, as in `0 <= i < n`")
        .with_help("compare each pair separately, joined with `and`")
}

/// How tightly comparisons bind their operands.
const COMPARISON_POWER: (u8, u8) = (7, 8);

/// How tightly `not` binds its operand: looser than comparisons.
const NOT_POWER: u8 = 5;

/// How tightly ranges bind their ends: looser than arithmetic.
const RANGE_POWER: (u8, u8) = (11, 12);

/// How tightly a unary `-` binds its operand: looser than `**`.
const NEGATION_POWER: u8 = 17;

fn is_comparison(kind: SyntaxKind) -> bool {
    CompareOp::from_kind(kind).is_some()
}

/// Whether `kind` is an operator that binds as tightly as a comparison,
/// none of which chain with each other except comparisons themselves.
fn is_comparison_level(kind: SyntaxKind) -> bool {
    is_comparison(kind)
        || matches!(
            kind,
            SyntaxKind::IsKw | SyntaxKind::InKw | SyntaxKind::NotKw
        )
}

/// Whether `kind` is `:=` or a compound assignment such as `+=`.
fn is_assignment_operator(kind: SyntaxKind) -> bool {
    use SyntaxKind as K;
    matches!(
        kind,
        K::ColonEq
            | K::PlusEq
            | K::MinusEq
            | K::StarEq
            | K::Star2Eq
            | K::SlashEq
            | K::Slash2Eq
            | K::PercentEq
    )
}

fn starts_expression(kind: SyntaxKind) -> bool {
    use SyntaxKind as K;
    matches!(
        kind,
        K::IntNumber
            | K::FloatNumber
            | K::TrueKw
            | K::FalseKw
            | K::Ident
            | K::QuotedIdent
            | K::LParen
            | K::LBrace
            | K::Minus
            | K::NotKw
            | K::Dollar
            | K::StringTag
            | K::StringOpen
            | K::NoneKw
            | K::IfKw
            | K::MatchKw
            | K::ForKw
            | K::WhileKw
            | K::BreakKw
            | K::ContinueKw
            | K::ReturnKw
            | K::ThisKw
            | K::TypeofKw
            | K::TryKw
            | K::ThrowKw
            | K::AbortKw
            | K::AssertKw
            | K::LBracket
    )
}

/// Whether `kind` can start a type.
fn starts_type(kind: SyntaxKind) -> bool {
    use SyntaxKind as K;
    kind.is_name()
        || matches!(
            kind,
            K::IntNumber
                | K::FloatNumber
                | K::TrueKw
                | K::FalseKw
                | K::NoneKw
                | K::StringTag
                | K::StringOpen
                | K::Minus
                | K::LBracket
                | K::LBrace
                | K::LParen
                | K::TypeofKw
        )
}

/// Whether `kind` can be part of an unquoted path: a word, including one
/// that is a keyword elsewhere, a number, or the punctuation a directory's
/// name or a path can hold.
fn is_path_token(kind: SyntaxKind) -> bool {
    use SyntaxKind as K;
    kind.is_name()
        || matches!(
            kind,
            K::TrueKw
                | K::FalseKw
                | K::AndKw
                | K::OrKw
                | K::NotKw
                | K::LetKw
                | K::MutKw
                | K::IfKw
                | K::ElseKw
                | K::ForKw
                | K::InKw
                | K::WhileKw
                | K::MatchKw
                | K::BreakKw
                | K::ContinueKw
                | K::IsKw
                | K::NoneKw
                | K::FnKw
                | K::ReturnKw
                | K::ThisKw
                | K::TypeofKw
                | K::TryKw
                | K::CatchKw
                | K::ThrowKw
                | K::AbortKw
                | K::AssertKw
                | K::IntNumber
                | K::FloatNumber
                | K::Slash
                | K::Dot
                | K::Dot2
                | K::Minus
                | K::Plus
                | K::Star
                | K::At
        )
}

fn is_opening(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::LParen | SyntaxKind::LBracket | SyntaxKind::LBrace | SyntaxKind::InterpOpen
    )
}

fn is_closing(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::RParen | SyntaxKind::RBracket | SyntaxKind::RBrace | SyntaxKind::InterpClose
    )
}

/// How many line breaks `text` holds, counting `\r\n` as one.
fn line_breaks(text: &str) -> usize {
    text.matches('\n').count() + text.matches('\r').count() - text.matches("\r\n").count()
}

impl Production<SyntaxKind> for Parser<'_> {
    type Mark = ();
    fn begin(&mut self, kind: SyntaxKind) {
        self.start(kind)
    }
    fn end(&mut self, (): ()) {
        self.finish()
    }
}
impl Production<FnMode> for Parser<'_> {
    type Mark = ();
    fn begin(&mut self, mode: FnMode) {
        self.start_declaration(mode.node())
    }
    fn end(&mut self, (): ()) {
        self.finish()
    }
}

impl Parser<'_> {
    // Tokens.
    //
    // Looking at the next token skips trivia without taking it. Trivia is
    // only added to the tree just before a token or a node is, so that it
    // goes into the node that encloses it and every node starts and ends
    // with a token of its own.

    /// Adds any trivia before the next token to the open node.
    fn skip_trivia(&mut self) {
        while self.tokens.peek(0).is_some_and(|t| t.kind.is_trivia()) {
            self.bump_any();
        }
    }

    /// The index and offset of the next token that is not trivia.
    fn next_significant(&self) -> (usize, u32) {
        self.tokens.after_trivia(self.offset, SyntaxKind::is_trivia)
    }

    fn nth(&self, n: usize) -> SyntaxKind {
        self.tokens
            .significant(n, |t| t.kind.is_trivia())
            .map_or(SyntaxKind::Eof, |t| t.kind)
    }

    /// The next token's kind, after trivia.
    fn current(&self) -> SyntaxKind {
        self.nth(0)
    }

    /// The next token's range, after trivia; empty at the end of the input.
    fn current_range(&self) -> TextRange {
        let (index, offset) = self.next_significant();
        let len = self.tokens.get(index).map_or(0, |token| token.len);
        TextRange::at(TextSize::new(offset), TextSize::new(len))
    }

    fn current_text(&self) -> &str {
        &self.text[self.current_range()]
    }

    /// Whether a line break separates the next token from the one before,
    /// not counting one continued by `\`. The trivia between them is read
    /// whether or not it has been added to the tree.
    fn line_break_before(&self) -> bool {
        let (end, _) = self.next_significant();
        if let Some((at, broken)) = self.break_read.get()
            && at == end
        {
            return broken;
        }
        let (start, offset) = self.trivia_before();
        let mut continued = false;
        let mut offset = offset as usize;
        let mut broken = false;
        for token in &self.tokens[start..end] {
            let text = &self.text[offset..offset + token.len as usize];
            offset += token.len as usize;
            match token.kind {
                SyntaxKind::Backslash => continued = true,
                SyntaxKind::Whitespace => {
                    let breaks = line_breaks(text);
                    if breaks > usize::from(continued) {
                        broken = true;
                        break;
                    }
                    if breaks > 0 {
                        continued = false;
                    }
                }
                _ => {}
            }
        }
        self.break_read.set(Some((end, broken)));
        broken
    }

    /// Whether the bracket `closer` closes is unfinished: its closer is not
    /// next, and the input or the line ends first. Then only the missing
    /// closer is reported, not what is missing before it as well.
    fn unfinished(&self, closer: SyntaxKind) -> bool {
        let kind = self.current();
        kind != closer && (kind == SyntaxKind::Eof || self.line_break_before())
    }

    /// Where the trivia before the next significant token starts, whether
    /// or not it has been added to the tree: the index of its first token,
    /// and the offset, which is where the significant token before ends.
    fn trivia_before(&self) -> (usize, u32) {
        let (mut start, mut offset) = self.next_significant();
        while start > 0 && self.tokens[start - 1].kind.is_trivia() {
            start -= 1;
            offset -= self.tokens[start].len;
        }
        (start, offset)
    }

    /// Where a thing expected before the next token is missing, for a
    /// diagnostic, and what was found there instead, as `, found …`: the
    /// next token, if it is on the line of the token before; otherwise the
    /// end of the token before, since the missing thing belongs on its
    /// line, and only the end of the input, if that is what follows.
    fn expected_place(&self) -> (Span, String) {
        let kind = self.current();
        let found = format!(", found {}", kind.describe());
        if kind != SyntaxKind::Eof && !self.line_break_before() {
            return (self.current_span(), found);
        }
        let (_, end) = self.trivia_before();
        let found = if kind == SyntaxKind::Eof {
            found
        } else {
            String::new()
        };
        (self.span(TextRange::empty(TextSize::new(end))), found)
    }

    /// Adds the next token, trivia or not, to the open node.
    fn bump_any(&mut self) {
        let token = *self.tokens.bump().expect("token before EOF");
        self.builder
            .token(rowan::SyntaxKind(token.kind as u16), token.len);
        self.offset += token.len;
    }

    /// Adds the next token, after trivia, to the open node.
    fn bump(&mut self) {
        self.skip_trivia();
        self.bump_any();
    }

    // Nodes.

    fn start(&mut self, kind: SyntaxKind) {
        self.skip_trivia();
        self.builder.start_node(rowan::SyntaxKind(kind as u16));
    }

    fn start_at(&mut self, checkpoint: rowan::Checkpoint, kind: SyntaxKind) {
        self.builder
            .start_node_at(checkpoint, rowan::SyntaxKind(kind as u16));
    }

    /// Starts a declaration's node, `kind`, around the properties written
    /// before it, if there are any.
    fn start_declaration(&mut self, kind: SyntaxKind) {
        match self.properties.take() {
            Some(checkpoint) => self.start_at(checkpoint, kind),
            None => self.start(kind),
        }
    }

    fn finish(&mut self) {
        self.builder.finish_node();
    }

    /// Wraps the next token in an error node.
    fn bump_error(&mut self) {
        self.start(SyntaxKind::Error);
        self.bump();
        self.finish();
    }

    // Diagnostics.

    fn span(&self, range: TextRange) -> Span {
        Span::new(self.file, range)
    }

    fn current_span(&self) -> Span {
        let range = self.current_range();
        self.span(range)
    }

    /// Reports the diagnostic `make` makes, unless the input has been
    /// refused for nesting too deeply: the parser stops there, so whatever
    /// it finds after is only a consequence.
    ///
    /// Every diagnostic is made here, in a function of its own that is
    /// never inlined, so that the frames of the functions the parser
    /// recurses through hold none: see [`PARSE_STACK`].
    #[cold]
    #[inline(never)]
    fn report_with(&mut self, make: impl FnOnce(&Self) -> Diagnostic) {
        if !self.too_deep {
            let diagnostic = make(self);
            self.diagnostics.push(diagnostic);
        }
    }

    /// Reports that the input nests too deeply, once, and stops the parser.
    #[cold]
    #[inline(never)]
    fn refuse_depth(&mut self) {
        if !self.too_deep {
            let span = self.current_span();
            self.too_deep = true;
            self.diagnostics.push(
                Diagnostic::error("this expression is nested too deeply", span)
                    .with_primary_label(format!("nesting passes {MAX_NESTING} levels here"))
                    .with_help("split the expression into smaller parts"),
            );
        }
    }

    /// Reports each `\` that is not the last thing on its line, apart from a
    /// comment.
    fn check_backslashes(&mut self) {
        let mut offset = 0u32;
        let tokens = self.tokens;
        for (index, token) in tokens.iter().enumerate() {
            let range = TextRange::at(TextSize::new(offset), TextSize::new(token.len));
            offset += token.len;
            if token.kind != SyntaxKind::Backslash {
                continue;
            }
            let mut after = self.tokens[index + 1..].iter();
            let mut text_offset = offset as usize;
            let mut ends_line = false;
            let mut at_end = true;
            for next in after.by_ref() {
                at_end = false;
                let text = &self.text[text_offset..text_offset + next.len as usize];
                text_offset += next.len as usize;
                match next.kind {
                    SyntaxKind::Whitespace if line_breaks(text) > 0 => {
                        ends_line = true;
                        break;
                    }
                    SyntaxKind::Whitespace | SyntaxKind::Comment => at_end = true,
                    _ => break,
                }
            }
            if ends_line {
                continue;
            }
            let span = self.span(range);
            self.report_with(|_| {
                if at_end {
                    Diagnostic::error(
                        "`\\` continues a statement onto the next line, but there is none",
                        span,
                    )
                } else {
                    Diagnostic::error("`\\` must be the last thing on its line", span).with_note(
                        "`\\` continues a statement onto the next line; only a comment can follow it",
                    )
                }
            });
        }
    }

    // Statements.

    fn root(&mut self) {
        // Not `start`, which would add leading trivia before the root.
        self.builder
            .start_node(rowan::SyntaxKind(SyntaxKind::Root as u16));
        self.statements();

        // Whatever is left could not be parsed.
        if self.current() != SyntaxKind::Eof {
            self.start(SyntaxKind::Error);
            while self.current() != SyntaxKind::Eof {
                self.bump();
            }
            self.finish();
        }
        self.skip_trivia();
        self.finish();
    }

    /// Statements up to the end of the input or, in a block, its `}`.
    /// Returns the depth of the deepest.
    fn statements(&mut self) -> u32 {
        let mut deepest = 0;
        // Where the last statement ended, for fixes that continue it.
        let mut previous_end: Option<TextSize> = None;
        while !self.too_deep {
            match self.current() {
                SyntaxKind::Eof => break,
                kind if Some(kind) == self.closer => break,
                _ if self.bracket_ends() => break,
                SyntaxKind::Semicolon => {
                    self.bump();
                    continue;
                }
                SyntaxKind::Comma => {
                    self.comma_separator();
                    continue;
                }
                kind if is_closing(kind) => {
                    let span = self.current_span();
                    self.report_with(|_| {
                        Diagnostic::error(format!("{} closes nothing", kind.describe()), span)
                    });
                    self.bump_error();
                    continue;
                }
                _ => {}
            }

            let before = self.tokens.position();
            deepest = deepest.max(self.statement(previous_end));
            if self.tokens.position() == before {
                // Nothing could start a statement here: skip the token, so
                // that parsing goes on.
                let span = self.current_span();
                let found = self.current().describe();
                self.report_with(|_| {
                    Diagnostic::error(format!("expected a statement, found {found}"), span)
                });
                self.bump_error();
            }
            previous_end = Some(TextSize::new(self.offset));
            self.end_of_statement();
        }
        deepest
    }

    /// Reports a `,` used to separate statements, with a fix, and takes it.
    fn comma_separator(&mut self) {
        let span = self.current_span();
        self.report_with(|_| {
            Diagnostic::error("statements are separated by `;`, not `,`", span)
                .with_note("`,` separates the items of a list")
                .with_suggestion("use `;`", span, ";")
        });
        self.bump_error();
    }

    /// Checks that the statement just parsed is followed by a separator or
    /// the end of its block, and skips to one if it is not.
    fn end_of_statement(&mut self) {
        // Properties nothing took, before a statement that failed to be
        // the declaration it began as, are not the next statement's.
        self.properties = None;
        if self.too_deep {
            return;
        }
        let kind = self.current();
        // A bracket that closes nothing is reported by the caller.
        if matches!(
            kind,
            SyntaxKind::Semicolon | SyntaxKind::Comma | SyntaxKind::Eof
        ) || is_closing(kind)
            || self.line_break_before()
        {
            return;
        }
        let span = self.current_span();
        self.report_with(|_| {
            let diagnostic = Diagnostic::error(
                format!(
                    "expected `;` or a line break after the statement, found {}",
                    kind.describe()
                ),
                span,
            );
            if kind == SyntaxKind::Eq {
                diagnostic.with_help("to compare, use `==`")
            } else {
                diagnostic
            }
        });
        self.skip_rest_of_statement();
    }

    /// Wraps the rest of the statement in an error node: up to a separator
    /// or the end of the block, passing over anything in brackets that are
    /// closed. A bracket that is not ends at the end of its line. The next
    /// token, which the error was reported at, is taken whatever line it
    /// starts.
    fn skip_rest_of_statement(&mut self) {
        self.start(SyntaxKind::Error);
        let mut first = true;
        loop {
            match self.current() {
                SyntaxKind::Eof | SyntaxKind::Semicolon => break,
                kind if is_closing(kind) || Some(kind) == self.closer => break,
                _ if !first && self.line_break_before() => break,
                _ => self.bump_bracketed(),
            }
            first = false;
        }
        self.finish();
    }

    /// One statement. Returns its depth.
    fn statement(&mut self, previous_end: Option<TextSize>) -> u32 {
        use SyntaxKind as K;
        match self.current() {
            K::LetKw if self.type_decl_follows(1) => self.type_decl(),
            K::Ident if self.type_decl_follows(0) => self.type_decl(),
            K::LetKw if self.nth(1) == K::FnKw => self.fn_def(FnMode::Definition),
            K::LetKw if self.extern_at(1).is_some() => self.extern_declaration(1),
            K::LetKw if self.defkind_at(1) => self.fn_def(FnMode::Kind),
            K::LetKw if self.property_at(1) => self.property_decl(),
            K::LetKw if self.kinded_def_at(1) => self.fn_def(FnMode::Kinded),
            K::LetKw | K::MutKw => self.binding(),
            K::Ident if self.impl_follows() => self.impl_decl(),
            K::Ident if self.import_follows() => self.import(),
            K::Ident if self.current_text() == "extern" && self.extern_at(0).is_some() => {
                self.extern_declaration(0)
            }
            K::FnKw if self.nth(1) != K::At => self.fn_def(FnMode::Definition),
            K::Ident if self.current_text() == "static" && self.nth(1) == K::FnKw => {
                self.fn_def(FnMode::Definition)
            }
            K::Pound => self.with_properties(previous_end),
            K::Ident if self.defkind_at(0) => self.fn_def(FnMode::Kind),
            K::Ident if self.property_at(0) => self.property_decl(),
            K::Dot3 => self.spread(),
            K::LBracket if self.bracket_then_eq() => self.binding(),
            K::Dollar if self.computed_entry_follows() => self.binding(),
            kind if kind.is_name() && matches!(self.nth(1), K::Eq | K::Colon) => self.binding(),
            kind if kind.is_name() && self.dotted_declaration_follows(0) => self.binding(),
            kind if kind.is_name() && is_assignment_operator(self.nth(1)) => self.assignment(),
            K::Ident
                if self.current_text() == "defer" && self.gap_after_next() == (true, false) =>
            {
                self.start(K::DeferStmt);
                let keyword = self.current_range();
                self.bump();
                let depth = self.keyword_operand(keyword);
                self.finish();
                depth + 1
            }
            // After the forms above, which it never is, so that most
            // statements that start with a name are not looked through for
            // it.
            kind if kind.is_name() && self.kinded_def_at(0) => self.fn_def(FnMode::Kinded),
            K::Plus => self.plus_statement(previous_end),
            _ => {
                self.start(K::ExprStmt);
                let depth = self.expression(0);
                self.finish();
                depth.unwrap_or(0)
            }
        }
    }

    /// `x = 1`, `let x = 1`, `mut x: Int = 1` and `let mut x = 1`, and a
    /// field whose key is computed: `[80] = "http"` or `$name = 1`.
    fn binding(&mut self) -> u32 {
        self.start_declaration(SyntaxKind::Binding);
        let reported = self.diagnostics.len();
        let mut plain = true;
        if self.current() == SyntaxKind::LetKw {
            plain = false;
            self.bump();
        }
        if self.current() == SyntaxKind::MutKw {
            plain = false;
            self.bump();
        }
        let dotted = self.current().is_name() && self.dotted_declaration_follows(0);
        if dotted {
            self.dotted_prefix();
        }
        let name = self.current_range();
        let mut pattern_depth = 0;
        if self.current().is_name() {
            self.start(SyntaxKind::Name);
            self.name_token();
            self.finish();
        } else if plain && self.current() == SyntaxKind::LBracket && self.keyed_entry_follows() {
            pattern_depth = self.key_name();
        } else if self.current() == SyntaxKind::Dollar {
            self.computed_name();
            pattern_depth = 1;
        } else if matches!(self.current(), SyntaxKind::LBrace | SyntaxKind::LBracket) {
            pattern_depth = self.pattern();
        } else {
            let span = self.current_span();
            let found = self.current().describe();
            self.report_with(|_| {
                Diagnostic::error(format!("expected a name, found {found}"), span)
            });
        }

        let mut type_depth = 0;
        if self.current() == SyntaxKind::Colon {
            type_depth = self.type_annotation();
        }

        let depth = if self.current() == SyntaxKind::Eq {
            let eq = self.current_range();
            if !self.glued_to_name(name, eq, plain && !dotted) {
                self.check_spacing(eq);
            }
            self.bump();
            self.value(eq)
        } else {
            // A name or type reported unfinished, with the line ending after
            // it, is not reported again for the value it has yet to have.
            if !(self.diagnostics.len() > reported && self.line_break_before()) {
                self.report_with(|p| {
                    let (span, found) = p.expected_place();
                    Diagnostic::error(format!("expected `=`{found}"), span)
                });
            }
            0
        };
        self.finish();
        depth.max(pattern_depth).max(type_depth)
    }

    /// Whether significant token `at` starts the dotted name of a
    /// declaration, as in `dev.peios.installerd = …`: names joined by dots,
    /// with nothing between them, then one of `after`.
    fn dotted_name_follows(&self, at: usize, after: &[SyntaxKind]) -> bool {
        use SyntaxKind as K;
        let mut ahead = self.ahead().skip(at);
        if !ahead.next().is_some_and(|first| first.kind.is_name()) {
            return false;
        }
        let mut dots = 0;
        loop {
            let next = ahead.next();
            match next {
                Some(dot) if dot.kind == K::Dot && dot.glued => {}
                _ => return dots > 0 && after.contains(&next.map_or(K::Eof, |next| next.kind)),
            }
            if !ahead
                .next()
                .is_some_and(|name| name.kind.is_name() && name.glued)
            {
                return false;
            }
            dots += 1;
        }
    }

    /// Whether a binding's dotted name starts at significant token `at`, as
    /// in `dev.peios.installerd = …`.
    fn dotted_declaration_follows(&self, at: usize) -> bool {
        self.dotted_name_follows(at, &[SyntaxKind::Eq, SyntaxKind::Colon])
    }

    /// Whether significant token `at` is the word `defkind` starting a
    /// `defkind`: followed on its line by a name. Anywhere else, `defkind`
    /// is an ordinary name.
    fn defkind_at(&self, at: usize) -> bool {
        self.nth(at) == SyntaxKind::Ident
            && self.nth_text(at) == "defkind"
            && self.nth(at + 1).is_name()
            && !self.gap_after(at).1
    }

    /// Whether significant token `at` is the word `property` starting a
    /// property's declaration: followed on its line by a name, perhaps
    /// after the word `repeated`, and then `(` or `<`. Anywhere else,
    /// `property` is an ordinary name, as in `property = 1` or
    /// `x.property`.
    fn property_at(&self, at: usize) -> bool {
        use SyntaxKind as K;
        let mut ahead = self.ahead().skip(at);
        if !ahead
            .next()
            .is_some_and(|first| first.kind == K::Ident && self.nth_text(at) == "property")
        {
            return false;
        }
        let Some(name) = ahead
            .next()
            .filter(|name| name.kind.is_name() && name.same_line)
        else {
            return false;
        };
        let mut next = ahead.next();
        // `repeated` before a name is the word; before a bracket, it is the
        // property's name.
        if name.kind == K::Ident
            && self.nth_text(at + 1) == "repeated"
            && next.is_some_and(|next| next.kind.is_name() && next.same_line)
        {
            next = ahead.next();
        }
        // A name that ends the statement is a declaration with its
        // parameters missing, which is reported.
        match next {
            Some(next) if next.same_line => matches!(next.kind, K::LParen | K::Lt | K::Semicolon),
            _ => true,
        }
    }

    /// Whether a definition written with its kind starts at significant
    /// token `at`: the kind, a name or a member of an enum, as in
    /// `Toolchain::C`, then on its line the definition's name, perhaps
    /// dotted or computed, and `(` or `<`, as in `test boots()`. Two names
    /// next to each other are nothing else, so reading this changes no
    /// input that parsed without it.
    fn kinded_def_at(&self, at: usize) -> bool {
        use SyntaxKind as K;
        let mut ahead = self.ahead().skip(at);
        if !ahead.next().is_some_and(|first| first.kind.is_name()) {
            return false;
        }
        let mut next = ahead.next();
        // A kind keyed on an enum is named by its member.
        while next.is_some_and(|colons| colons.kind == K::ColonColon && colons.same_line) {
            if !ahead
                .next()
                .is_some_and(|member| member.kind.is_name() && member.same_line)
            {
                return false;
            }
            next = ahead.next();
        }
        let Some(name) = next.filter(|name| name.same_line) else {
            return false;
        };
        match name.kind {
            K::Dollar => {
                if !ahead
                    .next()
                    .is_some_and(|name| name.kind.is_name() && name.glued)
                {
                    return false;
                }
            }
            kind if kind.is_name() => {}
            _ => return false,
        }
        loop {
            match ahead.next() {
                Some(dot) if dot.kind == K::Dot && dot.glued => {
                    if !ahead
                        .next()
                        .is_some_and(|name| name.kind.is_name() && name.glued)
                    {
                        return false;
                    }
                }
                Some(next) => {
                    return matches!(next.kind, K::LParen | K::Lt) && next.same_line;
                }
                None => return false,
            }
        }
    }

    /// Whether the name that is next starts a type read through fields:
    /// names joined by dots, with nothing between them, then `::`, as in
    /// `util.Toolchain::C`, a touching `<`, as in `util.Pair<Int>`, or a
    /// block on the same line, as in `util.Version{ … }`. Without them,
    /// `a.b` reads a field, including in the comparison `a.b < c`.
    fn qualified_path_follows(&self) -> bool {
        use SyntaxKind as K;
        let mut ahead = self.ahead().skip(1);
        let mut dots = 0;
        loop {
            let next = ahead.next();
            match next {
                Some(dot) if dot.kind == K::Dot && dot.glued => {}
                _ => {
                    return dots > 0
                        && next.is_some_and(|next| match next.kind {
                            K::ColonColon | K::Lt => next.glued,
                            K::LBrace => !self.no_block && next.same_line,
                            _ => false,
                        });
                }
            }
            if !ahead
                .next()
                .is_some_and(|name| name.kind.is_name() && name.glued)
            {
                return false;
            }
            dots += 1;
        }
    }

    /// The significant tokens from the next one on, read in one pass, each
    /// with whether it touches the token before it, as [`Parser::glued`]
    /// says, and whether it is on the line of the significant one before.
    ///
    /// A lookahead that reads token after token reads them through this:
    /// `nth` and `glued` each count again from the next token, so reading
    /// along a chain through them, as along the dots of `a.b.c`, takes
    /// time in the square of its length.
    fn ahead(&self) -> impl Iterator<Item = Ahead> + '_ {
        let (mut index, mut offset) = self.next_significant();
        let mut broken = false;
        std::iter::from_fn(move || {
            while let Some(&token) = self.tokens.get(index) {
                let start = offset as usize;
                offset += token.len;
                index += 1;
                if token.kind.is_trivia() {
                    let text = &self.text[start..offset as usize];
                    broken |= token.kind == SyntaxKind::Whitespace && line_breaks(text) > 0;
                    continue;
                }
                let ahead = Ahead {
                    kind: token.kind,
                    glued: index > 1 && !self.tokens[index - 2].kind.is_trivia(),
                    same_line: !broken,
                };
                broken = false;
                return Some(ahead);
            }
            None
        })
    }

    /// Whether significant token `n` after the next one directly follows
    /// the one before it, with nothing between them.
    fn glued(&self, n: usize) -> bool {
        let (mut index, _) = self.next_significant();
        let mut left = n;
        while index < self.tokens.len() {
            if !self.tokens[index].kind.is_trivia() {
                if left == 0 {
                    return index > 0 && !self.tokens[index - 1].kind.is_trivia();
                }
                left -= 1;
            }
            index += 1;
        }
        false
    }

    /// `dev.peios.`: the names before a dotted declaration's own, each
    /// followed by its dot.
    fn dotted_prefix(&mut self) {
        self.start(SyntaxKind::DottedPrefix);
        while self.current().is_name() && self.nth(1) == SyntaxKind::Dot {
            self.start(SyntaxKind::Name);
            self.name_token();
            self.finish();
            self.bump();
        }
        self.finish();
    }

    /// `: Type`, the type written for a binding, a parameter or a result.
    /// Returns its depth.
    fn type_annotation(&mut self) -> u32 {
        self.start(SyntaxKind::TypeAnnotation);
        let colon = self.current_range();
        self.bump();
        self.depth += 1;
        let depth = self
            .nested(|parser| Some(parser.type_expr(Some(colon))))
            .unwrap_or(0);
        self.depth -= 1;
        self.finish();
        depth + 1
    }

    /// Reports `x+= 1`, which reads as the name `x+` followed by `=`, if the
    /// name at `name` ends in `+` or `-` and runs straight into the `=` at
    /// `eq`. Returns whether it did.
    fn glued_to_name(&mut self, name: TextRange, eq: TextRange, can_assign: bool) -> bool {
        let text = &self.text[name];
        let Some(operator) = text.chars().last().filter(|c| matches!(c, '+' | '-')) else {
            return false;
        };
        if name.end() != eq.start() {
            return false;
        }
        let both = name.cover(eq);
        let stem = &text[..text.len() - 1];
        let span = self.span(both);
        let (index, _) = self.next_significant();
        let space = if self
            .tokens
            .get(index + 1)
            .is_some_and(|token| token.kind.is_trivia())
        {
            ""
        } else {
            " "
        };
        self.report_with(|_| {
            let mut diagnostic = Diagnostic::error(
                format!("`{text}=` reads as the name `{text}` followed by `=`"),
                span,
            )
            .with_note("names can contain `-` and `+`, so `=` needs a space before it");
            // A declaration with `let`, `mut` or a dotted path cannot
            // become an assignment by adding spaces. A name such as
            // `if+` can, but its stem is a keyword on its own.
            if can_assign {
                diagnostic = diagnostic.with_possible_suggestion(
                    format!("to change `{stem}`, write `{operator}=` after a space"),
                    span,
                    format!("{} {operator}={space}", crate::name::display(stem)),
                );
            }
            diagnostic.with_possible_suggestion(
                format!("to declare `{text}`, add the spaces"),
                span,
                format!("{text} ={space}"),
            )
        });
        true
    }

    /// The text of the significant token `n` after the next one.
    fn nth_text(&self, n: usize) -> &str {
        let (mut index, mut offset) = self.next_significant();
        let mut left = n;
        while index < self.tokens.len() {
            let token = self.tokens[index];
            if !token.kind.is_trivia() {
                if left == 0 {
                    return &self.text[offset as usize..(offset + token.len) as usize];
                }
                left -= 1;
            }
            offset += token.len;
            index += 1;
        }
        ""
    }

    /// Whether significant token `at` is the word `type` starting a type
    /// declaration: followed by a name, then `=`, `<` or `::`. Anywhere
    /// else, `type` is an ordinary name, as in `type = "git"`.
    fn type_decl_follows(&self, at: usize) -> bool {
        use SyntaxKind as K;
        const AFTER: [SyntaxKind; 3] = [K::Eq, K::Lt, K::ColonColon];
        self.nth(at) == K::Ident
            && self.nth_text(at) == "type"
            && self.nth(at + 1).is_name()
            && (AFTER.contains(&self.nth(at + 2)) || self.dotted_name_follows(at + 1, &AFTER))
    }

    /// `type Size = { … }`, `type Pair<A, B> = …`, `type Version = distinct
    /// String`, `type Toolchain = enum { … }` or `type Toolchain::C = …`,
    /// perhaps after `let`. Returns its depth.
    fn type_decl(&mut self) -> u32 {
        use SyntaxKind as K;
        self.start_declaration(K::TypeDecl);
        if self.current() == K::LetKw {
            self.bump();
        }
        // The word `type`.
        self.bump();
        if self.current().is_name() && self.nth(1) == K::Dot {
            self.dotted_prefix();
        }
        self.start(K::Name);
        self.name_token();
        self.finish();
        while self.current() == K::ColonColon && !self.too_deep {
            let dot = self.current_range();
            self.bump();
            if self.current().is_name() && !self.line_break_before() {
                self.start(K::Name);
                self.name_token();
                self.finish();
            } else {
                self.missing_name(dot, true);
                // Unfinished at the end of its line, the declaration is not
                // reported again for the `=` it has yet to have.
                if self.current() == K::Eof || self.line_break_before() {
                    self.finish();
                    return 1;
                }
                break;
            }
        }
        let mut depth = 1;
        if self.current() == K::Lt {
            depth = depth.max(self.type_param_list());
        }
        if self.current() != K::Eq {
            let span = self.current_span();
            let found = self.current().describe();
            self.report_with(|_| Diagnostic::error(format!("expected `=`, found {found}"), span));
            self.finish();
            return depth;
        }
        let eq = self.current_range();
        self.check_spacing(eq);
        self.bump();
        let mut after = eq;
        // The words that say what kind of type it is, each an ordinary name
        // anywhere else: `distinct` only before a type, and `enum` with its
        // type, if any, after it.
        let mut is_enum = false;
        while self.current() == K::Ident && !self.too_deep {
            let word = self.current_range();
            match self.current_text() {
                "sealed" if !is_enum && starts_type(self.nth(1)) => {}
                "distinct" if !is_enum && starts_type(self.nth(1)) => {}
                "enum" if !is_enum => is_enum = true,
                "implicit" if is_enum => {}
                // `trait` before a brace starts the trait's members, which
                // end the declaration.
                "trait" if self.nth(1) == K::LBrace => {
                    self.bump();
                    depth = depth.max(self.member_list(true) + 1);
                    self.finish();
                    return depth;
                }
                _ => break,
            }
            self.bump();
            after = word;
        }
        // An enum's bound can be left out.
        let ends = matches!(self.current(), K::Eof | K::Semicolon)
            || Some(self.current()) == self.closer
            || self.line_break_before();
        if !(ends && is_enum) {
            self.depth += 1;
            let ty = self.nested(|parser| Some(parser.type_expr(Some(after))));
            self.depth -= 1;
            depth = depth.max(ty.unwrap_or(0) + 1);
        }
        self.finish();
        depth
    }

    /// `<A, B: Bound>`: the type parameters of a type or a definition.
    /// Returns its depth.
    fn type_param_list(&mut self) -> u32 {
        use SyntaxKind as K;
        let open = self.current_range();
        self.start(K::TypeParamList);
        self.bump();
        let inner = self.bracketed(K::Gt, false, |parser| {
            parser.nested(|parser| {
                let mut deepest = 0;
                while !parser.too_deep {
                    match parser.current() {
                        K::Eof | K::Gt => break,
                        kind if is_closing(kind) => break,
                        _ if parser.bracket_ends() => break,
                        _ => {}
                    }
                    parser.start(K::TypeParam);
                    if parser.current().is_name() {
                        parser.start(K::Name);
                        parser.name_token();
                        parser.finish();
                    } else {
                        let span = parser.current_span();
                        let found = parser.current().describe();
                        parser.report_with(|_| {
                            Diagnostic::error(
                                format!("expected a type parameter's name, found {found}"),
                                span,
                            )
                        });
                        parser.bump_error();
                    }
                    if parser.current() == K::Colon {
                        let colon = parser.current_range();
                        parser.bump();
                        deepest = deepest.max(parser.type_expr(Some(colon)));
                    }
                    parser.finish();
                    match parser.current() {
                        K::Comma => parser.bump(),
                        K::Eof | K::Gt => break,
                        kind if is_closing(kind) => break,
                        _ if parser.bracket_ends() => break,
                        _ if parser.after_dot_left() => {}
                        kind => {
                            let span = parser.current_span();
                            parser.report_with(|_| {
                                Diagnostic::error(
                                    format!("expected `,` or `>`, found {}", kind.describe()),
                                    span,
                                )
                            });
                            parser.bump_error();
                        }
                    }
                }
                Some(deepest)
            })
        });
        if !self.too_deep {
            self.close(open, K::Gt);
        }
        self.finish();
        inner.unwrap_or(0) + 1
    }

    /// The index of the token that closes the bracket at significant token
    /// index `index`, if it is closed.
    fn matching_close(&self, index: usize) -> Option<usize> {
        let mut nesting = 0u32;
        for (at, token) in self.tokens.iter().enumerate().skip(index) {
            if is_opening(token.kind) {
                nesting += 1;
            } else if is_closing(token.kind) {
                nesting = nesting.checked_sub(1)?;
                if nesting == 0 {
                    return Some(at);
                }
            }
        }
        None
    }

    /// The kind of the first significant token after token index `index`.
    fn significant_after(&self, index: usize) -> SyntaxKind {
        self.tokens
            .iter()
            .skip(index + 1)
            .find(|token| !token.kind.is_trivia())
            .map_or(SyntaxKind::Eof, |token| token.kind)
    }

    /// Whether the brackets that are next are followed by `=` or `:`, as
    /// a field's key or a list pattern is.
    fn bracket_then_eq(&self) -> bool {
        let (index, _) = self.next_significant();
        self.matching_close(index).is_some_and(|close| {
            matches!(
                self.significant_after(close),
                SyntaxKind::Eq | SyntaxKind::Colon
            )
        })
    }

    /// Whether the `[` that is next starts a field whose key is computed,
    /// as in `[80] = "http"`: one expression in brackets, then `=`.
    fn keyed_entry_follows(&self) -> bool {
        let (index, _) = self.next_significant();
        let Some(close) = self.matching_close(index) else {
            return false;
        };
        // A `,` directly inside makes it a list pattern.
        let mut nesting = 0u32;
        for token in &self.tokens[index + 1..close] {
            if is_opening(token.kind) {
                nesting += 1;
            } else if is_closing(token.kind) {
                nesting = nesting.saturating_sub(1);
            } else if token.kind == SyntaxKind::Comma && nesting == 0 {
                return false;
            }
        }
        matches!(
            self.significant_after(close),
            SyntaxKind::Eq | SyntaxKind::Colon
        )
    }

    /// Whether the `$` that is next starts a field whose name is computed,
    /// as in `$name = 1`.
    fn computed_entry_follows(&self) -> bool {
        match self.nth(1) {
            kind if kind.is_name() => matches!(self.nth(2), SyntaxKind::Eq | SyntaxKind::Colon),
            SyntaxKind::LParen => {
                let (index, _) = self.next_significant();
                let open = self.tokens[index + 1..]
                    .iter()
                    .position(|token| token.kind == SyntaxKind::LParen)
                    .map(|at| at + index + 1);
                open.and_then(|open| self.matching_close(open))
                    .is_some_and(|close| {
                        matches!(
                            self.significant_after(close),
                            SyntaxKind::Eq | SyntaxKind::Colon
                        )
                    })
            }
            _ => false,
        }
    }

    /// `[key]`, the key of a field that is not a name. Returns its depth.
    fn key_name(&mut self) -> u32 {
        let open = self.current_range();
        self.start(SyntaxKind::KeyName);
        self.bump();
        let inner = self.bracketed(SyntaxKind::RBracket, false, |parser| {
            parser.nested(|parser| parser.expression(0))
        });
        if !self.too_deep {
            if inner.is_none() && !self.unfinished(SyntaxKind::RBracket) {
                let span = self.current_span();
                let found = self.current().describe();
                self.report_with(|_| {
                    Diagnostic::error(format!("expected a key, found {found}"), span)
                });
            }
            self.close(open, SyntaxKind::RBracket);
        }
        self.finish();
        inner.unwrap_or(0) + 1
    }

    /// `$name` or `$(expression)`: a name computed from a string.
    fn computed_name(&mut self) {
        self.start(SyntaxKind::ComputedName);
        let dollar = self.current_range();
        self.bump();
        match self.current() {
            kind if kind.is_name() => {
                self.start(SyntaxKind::NameRef);
                self.name_token();
                self.finish();
            }
            SyntaxKind::LParen => {
                self.depth += 1;
                self.nested(|parser| parser.parenthesized());
                self.depth -= 1;
            }
            _ => {
                let span = self.current_span();
                let found = self.current().describe();
                self.report_with(|p| {
                    Diagnostic::error(
                        format!("expected a name or `(` after `$`, found {found}"),
                        span,
                    )
                    .with_label(p.span(dollar), "`$` computes a name from a string")
                });
            }
        }
        self.finish();
    }

    /// Whether the `<` that is next gives the name just before it types,
    /// as in `List<Int>` or `f<Int>(x)`: it touches the name, and a `>`
    /// closes it on the same line with only what a type holds between. A
    /// binary operator needs spaces, so `a<b` is never a comparison.
    ///
    /// Looking for the `>` reads on, perhaps to the end of the line, and a
    /// line such as `a<b<c<d…` has a `<` after each name. So one reading
    /// finds the answer for every `<` it passes, and keeps them, in
    /// [`TypeArgs`].
    fn type_args_follow(&mut self) -> bool {
        let (index, offset) = self.next_significant();
        if index != self.tokens.position()
            || index == 0
            || self
                .tokens
                .get(index)
                .is_none_or(|token| token.kind != SyntaxKind::Lt)
        {
            return false;
        }
        let opens = &self.type_args.opens;
        if let Ok(at) = opens.binary_search_by_key(&index, |&(open, _)| open) {
            return opens[at].1;
        }
        self.read_type_args(index, offset);
        self.type_args.opens[0].1
    }

    /// Reads on from the `<` that is token `index`, at `offset`, until a
    /// bracket closes it or it is found not to be closed, noting for it
    /// and for each `<` passed whether a `>` closes it, with only what a
    /// type holds between.
    ///
    /// The brackets nest, so a `<` passed is closed before the first is,
    /// and one not closed when the reading stops is not closed at all: it
    /// stops at the first's bracket, or where none can be.
    fn read_type_args(&mut self, index: usize, mut offset: u32) {
        use SyntaxKind as K;
        let (tokens, text) = (self.tokens, self.text);
        let TypeArgs { opens, open } = &mut self.type_args;
        opens.clear();
        open.clear();
        for (at, token) in tokens.iter().enumerate().skip(index) {
            let text = &text[offset as usize..(offset + token.len) as usize];
            offset += token.len;
            match token.kind {
                K::Lt => {
                    open.push(Some(opens.len()));
                    opens.push((at, false));
                }
                K::LParen | K::LBracket | K::LBrace => open.push(None),
                K::Gt | K::RParen | K::RBracket | K::RBrace => {
                    if let Some(Some(lt)) = open.pop() {
                        opens[lt].1 = token.kind == K::Gt;
                    }
                    if open.is_empty() {
                        return;
                    }
                }
                K::Whitespace if line_breaks(text) > 0 => return,
                kind if kind.is_trivia() => {}
                kind if kind.is_name() => {}
                K::Comma
                | K::Pipe
                | K::Question
                | K::Colon
                | K::Semicolon
                | K::Arrow
                | K::IntNumber
                | K::FloatNumber
                | K::TrueKw
                | K::FalseKw
                | K::NoneKw
                | K::StringTag
                | K::StringOpen
                | K::StringContent
                | K::StringClose
                | K::Minus
                | K::ColonColon
                | K::Dot3
                | K::TypeofKw => {}
                _ => return,
            }
        }
    }

    /// `x := 1` and compound assignments such as `x += 1`.
    fn assignment(&mut self) -> u32 {
        self.start(SyntaxKind::Assignment);
        self.start(SyntaxKind::NameRef);
        self.name_token();
        self.finish();
        let operator = self.current_range();
        self.check_spacing(operator);
        self.bump();
        let depth = self.value(operator);
        self.finish();
        depth
    }

    /// `...base`.
    fn spread(&mut self) -> u32 {
        self.start(SyntaxKind::Spread);
        let dots = self.current_range();
        self.bump();
        let depth = self.value(dots);
        self.finish();
        depth
    }

    /// The expression after the token at `after`, which needs one. Returns
    /// its depth.
    fn value(&mut self, after: TextRange) -> u32 {
        let depth = self.expression(0);
        if depth.is_none() && !self.too_deep {
            self.expected_operand(after);
        }
        depth.unwrap_or(0)
    }

    /// A statement starting with `+`, which cannot start one. A line
    /// starting with `+` most likely meant to continue the line before.
    fn plus_statement(&mut self, previous_end: Option<TextSize>) -> u32 {
        let plus = self.current_range();
        self.report_with(|p| {
            let span = p.span(plus);
            let mut diagnostic = Diagnostic::error("a statement cannot start with `+`", span);
            if let Some(end) = previous_end.filter(|_| p.line_break_before()) {
                diagnostic = diagnostic
                    .with_note("a line break ends a statement before a line that starts with `+`");
                // Move the `+` to the end of the line before. The edit runs to
                // the end of the operand's first token, so that it shows both
                // lines.
                let (index, _) = p.next_significant();
                let mut operand = plus.end();
                let mut after = p.tokens[index + 1..].iter();
                let mut token = after.next();
                while let Some(next) = token.filter(|next| next.kind == SyntaxKind::Whitespace) {
                    operand += TextSize::new(next.len);
                    token = after.next();
                }
                if let Some(token) = token.filter(|token| !token.kind.is_trivia()) {
                    let operand = TextRange::at(operand, TextSize::new(token.len));
                    let between = &p.text[TextRange::new(end, plus.start())];
                    let replacement = format!(" +{between}{}", &p.text[operand]);
                    diagnostic = diagnostic.with_edits(
                        "to continue the line before, end it with `+`",
                        vec![Edit::new(
                            p.span(TextRange::new(end, operand.end())),
                            replacement,
                        )],
                        Applicability::Possible,
                    );
                }
            }
            diagnostic
        });
        self.start(SyntaxKind::ExprStmt);
        self.bump_error();
        let depth = if starts_expression(self.current()) {
            self.expression(0)
        } else {
            None
        };
        self.finish();
        depth.unwrap_or(0)
    }

    /// Adds a name token, reporting it if it is malformed.
    fn name_token(&mut self) {
        let kind = self.current();
        let span = self.current_span();
        if let Err(error) = name_text(kind, self.current_text()) {
            self.report_with(|_| match error {
                QuotedNameError::Unclosed => {
                    Diagnostic::error("this name has no closing backtick", span)
                        .with_note("a name in backticks ends on the line it starts")
                }
                QuotedNameError::Empty => Diagnostic::error("a name cannot be empty", span),
                QuotedNameError::At => Diagnostic::error("a name cannot hold `@`", span)
                    .with_note(
                        "`@` separates a kind from a definition's name, as in `test@boots`, even in backticks",
                    ),
            });
        }
        self.bump();
    }

    // Expressions.

    /// An expression whose operators bind at least as tightly as
    /// `min_power`. Returns the depth of the tree it built, or `None` if it
    /// found no expression.
    fn expression(&mut self, min_power: u8) -> Option<u32> {
        self.skip_trivia();
        let checkpoint = self.builder.checkpoint();
        let mut depth = self.operand()?;
        // The comparison-level operator before, if any, which the next
        // cannot chain with, and likewise the range operator before.
        let mut comparison_before: Option<(&str, TextRange)> = None;
        let mut range_before: Option<TextRange> = None;
        // Whether operators that cannot chain were chained, and reported.
        let mut unchained = false;

        loop {
            if self.too_deep {
                return Some(depth);
            }
            let kind = self.current();
            let not_in = kind == SyntaxKind::NotKw && self.nth(1) == SyntaxKind::InKw;
            let Some((left_power, right_power)) =
                infix_power(kind).or_else(|| not_in.then_some(COMPARISON_POWER))
            else {
                break;
            };
            if left_power < min_power {
                break;
            }
            // A line starting with `+` or `-` starts a new statement.
            if self.lines_matter
                && matches!(kind, SyntaxKind::Plus | SyntaxKind::Minus)
                && self.line_break_before()
            {
                break;
            }

            if is_comparison_level(kind) {
                let described = if not_in { "`not in`" } else { kind.describe() };
                if let Some((before, before_range)) = comparison_before {
                    self.report_with(|p| {
                        Diagnostic::error(
                            format!("{described} cannot follow {before}"),
                            p.current_span(),
                        )
                        .with_label(p.span(before_range), "this comes first")
                        .with_help("add parentheses to say which is done first")
                    });
                    unchained = true;
                }
                comparison_before = Some((described, self.current_range()));
            }

            depth = if is_comparison(kind) {
                self.comparison(checkpoint, depth)
            } else if matches!(kind, SyntaxKind::Dot2 | SyntaxKind::Dot2Eq) {
                if let Some(before) = range_before {
                    self.report_with(|p| {
                        Diagnostic::error(
                            "a range cannot be the start of another",
                            p.current_span(),
                        )
                        .with_label(p.span(before), "this range comes first")
                    });
                    // The whole is an error, reported once. It holds what
                    // came before, so a chain of ranges nests as it goes.
                    self.start_at(checkpoint, SyntaxKind::Error);
                    self.bump();
                    let mut end = None;
                    if starts_expression(self.current()) {
                        self.depth += 1;
                        end = self.nested(|parser| parser.expression(right_power));
                        self.depth -= 1;
                    }
                    self.finish();
                    depth.max(end.unwrap_or(0)) + 1
                } else {
                    range_before = Some(self.current_range());
                    depth.max(self.range_end(checkpoint, right_power)) + 1
                }
            } else if not_in {
                self.start_at(checkpoint, SyntaxKind::BinaryExpr);
                self.bump();
                let right = self.operator_and_operand(right_power);
                self.finish();
                depth.max(right) + 1
            } else if kind == SyntaxKind::IsKw {
                self.start_at(checkpoint, SyntaxKind::IsExpr);
                let operator = self.current_range();
                self.check_spacing(operator);
                self.bump();
                let right = self.type_expr(Some(operator));
                self.finish();
                depth.max(right) + 1
            } else {
                self.binary_chain(checkpoint, depth, (left_power, right_power))
            };
            if self.depth + depth > MAX_NESTING {
                self.refuse_depth();
            }
        }
        if unchained {
            // Reported once already: the whole is an error.
            self.start_at(checkpoint, SyntaxKind::Error);
            self.finish();
        }
        Some(depth)
    }

    /// A binary operation whose left operand has been parsed since
    /// `checkpoint` and is `depth` deep, and whose operator, of binding
    /// `power`, is next. Operators that bind equally, as in `a + b - c`,
    /// make one node, which holds each operand: so a chain however long
    /// nests one level, and no stage recurses along it. That includes the
    /// operators that group to the right, `**` and `??`. Returns the depth
    /// of the whole.
    fn binary_chain(&mut self, checkpoint: rowan::Checkpoint, depth: u32, power: (u8, u8)) -> u32 {
        use SyntaxKind as K;
        let (left_power, right_power) = power;
        self.start_at(checkpoint, K::BinaryExpr);
        let mut deepest = depth;
        // An operator that groups to the right, as `**` and `??` do, takes
        // as its right operand only what binds more tightly than itself,
        // so that the rest of the chain is part of this node too, and does
        // not nest: the checker groups it to the right.
        let operand_power = if right_power < left_power {
            left_power + 1
        } else {
            right_power
        };
        loop {
            deepest = deepest.max(self.operator_and_operand(operand_power));
            if self.too_deep {
                break;
            }
            let kind = self.current();
            let same = infix_power(kind) == Some(power)
                && !is_comparison_level(kind)
                && !matches!(kind, K::Dot2 | K::Dot2Eq);
            // A line starting with `+` or `-` starts a new statement.
            let new_statement =
                self.lines_matter && matches!(kind, K::Plus | K::Minus) && self.line_break_before();
            if !same || new_statement {
                break;
            }
        }
        self.finish();
        deepest + 1
    }

    /// Takes the infix operator that is next, and its right operand, which
    /// binds at least as tightly as `power`. Returns the operand's depth.
    fn operator_and_operand(&mut self, power: u8) -> u32 {
        let operator = self.current_range();
        self.check_spacing(operator);
        self.bump();
        self.depth += 1;
        let right = self.nested(|parser| parser.expression(power));
        self.depth -= 1;
        if right.is_none() && !self.too_deep {
            self.expected_operand(operator);
        }
        right.unwrap_or(0)
    }

    /// A comparison, or a chain of them, whose first operand has been parsed
    /// since `checkpoint` and is `depth` deep. Reports a chain whose
    /// operators cannot chain. Returns the depth of the whole.
    fn comparison(&mut self, checkpoint: rowan::Checkpoint, depth: u32) -> u32 {
        self.start_at(checkpoint, SyntaxKind::ComparisonExpr);
        let mut deepest = depth;
        let mut previous: Option<(CompareOp, TextRange)> = None;
        let mut reported = false;
        while !self.too_deep {
            let Some(op) = CompareOp::from_kind(self.current()) else {
                break;
            };
            let operator = self.current_range();
            if let Some((before, before_range)) = previous
                && !before.chains_with(op)
                && !reported
            {
                reported = true;
                self.report_with(|p| {
                    bad_chain((before, p.span(before_range)), (op, p.span(operator)))
                });
            }
            previous = Some((op, operator));
            deepest = deepest.max(self.operator_and_operand(COMPARISON_POWER.1));
        }
        self.finish();
        deepest + 1
    }

    /// Reports the operator at `operator` if it lacks a space on either
    /// side, with a fix that adds them.
    ///
    /// Names can contain `-` and `+`, so `a-b` is a name; requiring spaces
    /// around every binary operator and every `=`, not only those, means
    /// nothing written without them ever quietly parses as something else.
    fn check_spacing(&mut self, operator: TextRange) {
        let (index, _) = self.next_significant();
        let spaced = |token: Option<&Token>| token.is_none_or(|token| token.kind.is_trivia());
        let before = index
            .checked_sub(1)
            .and_then(|before| self.tokens.get(before));
        let after = self.tokens.get(index + 1);
        let spaced_before = spaced(before);
        // An operator followed by something that cannot be its operand is
        // reported as missing one, not as missing a space.
        let spaced_after =
            spaced(after) || !after.is_some_and(|token| starts_expression(token.kind));
        if spaced_before && spaced_after {
            return;
        }
        let symbol = &self.text[operator];
        let replacement = format!(
            "{}{symbol}{}",
            if spaced_before { "" } else { " " },
            if spaced_after { "" } else { " " },
        );
        let span = self.span(operator);
        self.report_with(|_| {
            Diagnostic::error(format!("`{symbol}` needs a space on each side"), span)
                .with_note("names can contain `-` and `+`, so spaces tell an operator apart")
                .with_suggestion("add the spaces", span, replacement)
        });
    }

    /// Runs `parse` one level deeper, unless that is too deep.
    fn nested(&mut self, parse: impl FnOnce(&mut Self) -> Option<u32>) -> Option<u32> {
        if self.depth > MAX_NESTING {
            self.refuse_depth();
            return None;
        }
        parse(self)
    }

    /// Reports that the token at `operator` has no operand after it.
    fn expected_operand(&mut self, operator: TextRange) {
        self.report_with(|p| {
            let (span, found) = p.expected_place();
            let symbol = &p.text[operator];
            let diagnostic = Diagnostic::error(format!("expected an expression{found}"), span)
                .with_label(
                    p.span(operator),
                    format!("`{symbol}` needs an expression after it"),
                );
            if p.no_block && p.current() == SyntaxKind::LBrace {
                diagnostic
                    .with_note("a `{` after a condition starts the body")
                    .with_help("to use a block in the condition, put it in parentheses")
            } else {
                diagnostic
            }
        });
    }

    /// An operand and any field accesses after it. Skips, and reports,
    /// tokens that cannot start one. Returns `None`, having reported
    /// nothing, if the input ends or the enclosing bracket closes first.
    fn operand(&mut self) -> Option<u32> {
        self.skip_trivia();
        let checkpoint = self.builder.checkpoint();
        // A name, or a path such as `Toolchain::C`, can name a type, which
        // can be given types, as in `List<Int>`, and then a block, as in
        // `Version{ "1.3" }`.
        let mut names_type = self.current().is_name() && self.nth(1) != SyntaxKind::FatArrow;
        let mut typed = false;
        // A type read through fields, as in `util.Version{ … }` or
        // `util.Toolchain::C`, is a path.
        let mut depth = if self.current().is_name() && self.qualified_path_follows() {
            self.path(true)
        } else {
            self.primary()?
        };
        loop {
            if self.too_deep {
                break;
            }
            if names_type && !typed && self.type_args_follow() {
                typed = true;
                self.start_at(checkpoint, SyntaxKind::GenericExpr);
                let open = self.current_range();
                self.bump();
                let inner = self.bracketed(SyntaxKind::Gt, false, |parser| {
                    parser.nested(|parser| Some(parser.type_list(open)))
                });
                if !self.too_deep {
                    self.close(open, SyntaxKind::Gt);
                }
                self.finish();
                depth = depth.max(inner.unwrap_or(0)) + 1;
                continue;
            }
            if names_type
                && self.current() == SyntaxKind::LBrace
                && !self.no_block
                && !self.line_break_before()
            {
                names_type = false;
                self.start_at(checkpoint, SyntaxKind::ConstructExpr);
                depth = depth.max(self.block().unwrap_or(0)) + 1;
                self.finish();
                if self.depth + depth > MAX_NESTING {
                    self.refuse_depth();
                }
                continue;
            }
            names_type = false;
            // An index's `[` must be on the line of what it indexes: a line
            // starting with `[` starts a list.
            if self.current() == SyntaxKind::LBracket
                && !(self.lines_matter && self.line_break_before())
            {
                depth = depth.max(self.index(checkpoint)) + 1;
                if self.depth + depth > MAX_NESTING {
                    self.refuse_depth();
                }
                continue;
            }
            // A call's `(` must be on the line of what it calls, as an
            // index's `[` must.
            if self.current() == SyntaxKind::LParen
                && !(self.lines_matter && self.line_break_before())
            {
                depth = depth.max(self.call(checkpoint)) + 1;
                if self.depth + depth > MAX_NESTING {
                    self.refuse_depth();
                }
                continue;
            }
            if !matches!(self.current(), SyntaxKind::Dot | SyntaxKind::QuestionDot) {
                break;
            }
            // `lib.test@boots` reads a definition of a kind.
            let kinded = self.nth(1).is_name() && self.nth(2) == SyntaxKind::At && self.glued(2);
            self.start_at(
                checkpoint,
                if kinded {
                    SyntaxKind::KindedField
                } else {
                    SyntaxKind::FieldExpr
                },
            );
            let dot = self.current_range();
            self.bump();
            // A line that ends with the dot does not go on: the name on the
            // next line is not the field's.
            match self.current() {
                kind if kind.is_name() && !self.line_break_before() => {
                    self.start(SyntaxKind::NameRef);
                    self.name_token();
                    self.finish();
                    if kinded {
                        self.kinded_tail();
                    }
                }
                SyntaxKind::Dollar if !self.line_break_before() => self.computed_name(),
                _ => self.missing_name(dot, false),
            }
            self.finish();
            depth += 1;
            if self.depth + depth > MAX_NESTING {
                self.refuse_depth();
            }
        }
        Some(depth)
    }

    /// Whether the word `impl` is next, starting an `impl` block: followed,
    /// on its line, by a name, by type parameters that touch it, as in
    /// `impl<T>`, or by a bracket after a space, as in `impl { … }`.
    /// Anywhere else, `impl` is an ordinary name, as in `impl{ … }` or
    /// `impl[0]`.
    fn impl_follows(&self) -> bool {
        self.impl_at(0) || self.default_impl_follows()
    }

    /// Whether the significant token `at` after the next one is the word
    /// `impl` starting an `impl` block, as [`impl_follows`] says.
    ///
    /// [`impl_follows`]: Self::impl_follows
    fn impl_at(&self, at: usize) -> bool {
        use SyntaxKind as K;
        if self.nth(at) != K::Ident || self.nth_text(at) != "impl" {
            return false;
        }
        let (spaced, broken) = self.gap_after(at);
        if broken {
            return false;
        }
        match self.nth(at + 1) {
            kind if kind.is_name() => true,
            K::Lt => !spaced,
            K::LBrace | K::LParen | K::LBracket => spaced,
            _ => false,
        }
    }

    /// Whether the word `default` is next, directly before an `impl` block
    /// on its line: `default impl Debug for Version { … }`, an `impl` that
    /// gives way. Anywhere else, `default` is an ordinary name.
    fn default_impl_follows(&self) -> bool {
        self.current() == SyntaxKind::Ident
            && self.current_text() == "default"
            && !self.gap_after_next().1
            && self.impl_at(1)
    }

    /// What significant token `at` starts, if it is the word `extern`
    /// starting a declaration: followed on its line by `fn`, or by the
    /// word `type` and a name. Anywhere else, `extern` is an ordinary name,
    /// as in `extern = 1`, or `extern` alone on a line above a definition.
    /// Neither form is anything but an error without the word, so reading
    /// it changes no input that parsed without one.
    fn extern_at(&self, at: usize) -> Option<Extern> {
        use SyntaxKind as K;
        if self.nth(at) != K::Ident || self.nth_text(at) != "extern" {
            return None;
        }
        // A line break after it ends it, as a name. After `let`, the word
        // cannot be one, since a binding needs its `=` on its line.
        if at == 0 && self.gap_after_next().1 {
            return None;
        }
        let mut next = at + 1;
        let quoted = self.nth(next) == K::StringOpen;
        if quoted {
            next += 1;
            if self.nth(next) == K::StringContent {
                next += 1;
            }
            if self.nth(next) != K::StringClose {
                return Some(Extern::Incomplete);
            }
            next += 1;
        }
        match self.nth(next) {
            K::FnKw => Some(Extern::Fn),
            K::Ident
                if self.nth_text(next) == "type" && (quoted || self.nth(next + 1).is_name()) =>
            {
                Some(Extern::Type)
            }
            _ if quoted => Some(Extern::Incomplete),
            _ => None,
        }
    }

    /// The `extern` declaration whose word `extern` is significant token
    /// `at`. Returns its depth.
    fn extern_declaration(&mut self, at: usize) -> u32 {
        match self.extern_at(at) {
            Some(Extern::Fn) => self.fn_def(FnMode::Extern),
            Some(Extern::Type) => self.extern_type(),
            Some(Extern::Incomplete) => {
                self.start(SyntaxKind::Error);
                if at != 0 {
                    self.bump();
                }
                self.bump();
                let depth = self.extern_provider();
                let span = self.current_span();
                self.report_with(|_| {
                    Diagnostic::error("expected `fn` or `type` after the extern provider", span)
                });
                self.finish();
                depth
            }
            None => unreachable!("an `extern` declaration follows"),
        }
    }

    /// `extern type Handle`, perhaps after `let`: a type whose values only
    /// its host makes, which has no meaning written. Returns its depth.
    fn extern_type(&mut self) -> u32 {
        use SyntaxKind as K;
        self.start_declaration(K::TypeDecl);
        if self.current() == K::LetKw {
            self.bump();
        }
        // The words `extern` and `type`, with an optional provider.
        self.bump();
        let mut depth = self.extern_provider();
        self.bump();
        self.start(K::Name);
        self.name_token();
        self.finish();
        depth = depth.max(1);
        if self.current() == K::Lt {
            depth = depth.max(self.type_param_list());
        }
        if self.current() == K::Eq && !self.too_deep {
            let eq = self.current_range();
            self.report_with(|p| {
                Diagnostic::error("an `extern type` has no meaning written", p.span(eq))
                    .with_note("its host makes its values, and nothing else can, so it is a type of its own")
                    .with_help("to name another type, write `type Name = …` without `extern`")
            });
            self.bump();
            depth = depth.max(self.nested_type(eq) + 1);
        }
        self.finish();
        depth
    }

    /// Parses the optional quoted provider after `extern`.
    fn extern_provider(&mut self) -> u32 {
        if self.current() != SyntaxKind::StringOpen {
            return 0;
        }
        self.start(SyntaxKind::ExternProvider);
        let depth = self.string();
        self.finish();
        depth + 1
    }

    /// Whether the next token is the word `import` or `export` starting an
    /// import: followed, after a space on its line, by a name, `*` or a
    /// string. Anywhere else, each is an ordinary name, as in `import =
    /// 1` or `export(x)`.
    fn import_follows(&self) -> bool {
        use SyntaxKind as K;
        if !matches!(self.current_text(), "import" | "export") {
            return false;
        }
        let (spaced, broken) = self.gap_after_next();
        spaced
            && !broken
            && (self.nth(1).is_name() || matches!(self.nth(1), K::Star | K::StringOpen))
    }

    langwright_syntax::productions! {
    /// `import libs/helpers`, `import libs/helpers as h`, `import join,
    /// split as cut from libs/helpers`, `import * from "…"`, or any of
    /// these with `export`. Returns its depth.
        fn import() -> u32 = SyntaxKind::Import => |p| { p.read_import() }
    }
    fn read_import(&mut self) -> u32 {
        use SyntaxKind as K;
        self.imports += 1;
        let keyword = self.current_range();
        self.bump();
        if self.names_listed() {
            if self.current() == K::Star {
                self.bump();
            } else if self.no_names_before_from() {
                // `import from libs/helpers`, with the names still to be
                // written: an import of none from the path.
                let span = self.current_span();
                self.report_with(|_| Diagnostic::error("expected a name before `from`", span));
            } else {
                loop {
                    self.import_item();
                    if self.current() != K::Comma || self.line_break_before() || self.too_deep {
                        break;
                    }
                    self.bump();
                }
            }
            if self.current_text() == "from" && !self.line_break_before() {
                self.bump();
                self.import_path(keyword);
            } else {
                let span = self.current_span();
                let found = self.current().describe();
                self.report_with(|_| {
                    Diagnostic::error(format!("expected `from`, found {found}"), span)
                });
            }
        } else {
            self.import_path(keyword);
            if self.current() == K::Ident
                && self.current_text() == "as"
                && !self.line_break_before()
            {
                self.bump();
                self.import_name();
            }
        }
        1
    }

    /// Whether the next token is the word `from`, followed on its line by
    /// a path that is not the word `from` or `as`: an import with no names
    /// before `from`, as in `import from libs/helpers`, which would
    /// otherwise read `from` as the name it imports, and stop at the path.
    /// One that does import a name `from`, as `import from from a`,
    /// `import from as f from a` or `import from, x from a` do, reads it
    /// so.
    fn no_names_before_from(&self) -> bool {
        let next = self.nth(1);
        if self.current_text() != "from" || !(is_path_token(next) || next == SyntaxKind::StringOpen)
        {
            return false;
        }
        let (spaced, broken) = self.gap_after_next();
        spaced && !broken && !matches!(self.nth_text(1), "from" | "as")
    }

    /// Whether the word `from` is on the rest of the line, set apart by a
    /// space, so that an import lists names before it.
    ///
    /// Looking for it reads to the end of the line, and a line can hold
    /// many imports, as in `import a, import b, …`, which would read the
    /// line again for each. So the reading is kept, in
    /// [`Parser::names_read`], and one that starts within it has its
    /// answer.
    fn names_listed(&mut self) -> bool {
        let (start, mut offset) = self.next_significant();
        let (from, to, listed) = self.names_read;
        if (from..=to).contains(&start) {
            return listed;
        }
        let mut index = start;
        let mut listed = false;
        while let Some(token) = self.tokens.get(index) {
            let text = &self.text[offset as usize..(offset + token.len) as usize];
            match token.kind {
                SyntaxKind::Whitespace if line_breaks(text) > 0 => break,
                SyntaxKind::Semicolon | SyntaxKind::LBrace | SyntaxKind::RBrace => break,
                SyntaxKind::Ident
                    if text == "from"
                        && index > 0
                        && self.tokens[index - 1].kind == SyntaxKind::Whitespace =>
                {
                    listed = true;
                    break;
                }
                _ => {}
            }
            offset += token.len;
            index += 1;
        }
        self.names_read = (start, index, listed);
        listed
    }

    langwright_syntax::productions! {
        /// An optionally qualified import with a wildcard and/or local alias.
        fn import_item {
            node(SyntaxKind::ImportItem, {
                choose(import_kind_prefix, { take(2) }, {
                    choose(import_member_prefix, { take(4) }, {})
                })
                call(import_name)
                optional(SyntaxKind::ColonColon, {
                    expect(SyntaxKind::Star, missing_import_star)
                })
                choose(import_alias, { take(1) call(import_name) }, {})
            })
        }
        fn import_name {
            choose(at_import_name, {
                node(SyntaxKind::Name, { call(name_token) })
            }, { call(missing_import_name) })
        }
    }

    fn import_kind_prefix(&self) -> bool {
        self.current().is_name() && self.nth(1) == SyntaxKind::At
    }

    fn import_member_prefix(&self) -> bool {
        self.current().is_name()
            && self.nth(1) == SyntaxKind::ColonColon
            && self.nth(2).is_name()
            && self.nth(3) == SyntaxKind::At
    }

    fn import_alias(&self) -> bool {
        self.current() == SyntaxKind::Ident
            && self.current_text() == "as"
            && !self.line_break_before()
    }

    fn at_import_name(&self) -> bool {
        self.current().is_name()
    }

    fn missing_import_star(&mut self) {
        let span = self.current_span();
        let found = self.current().describe();
        self.report_with(|_| {
            Diagnostic::error(format!("expected `*` after `::`, found {found}"), span)
        });
    }

    fn missing_import_name(&mut self) {
        let span = self.current_span();
        let found = self.current().describe();
        self.report_with(|_| Diagnostic::error(format!("expected a name, found {found}"), span));
    }

    /// The path an import names: a string, or the tokens of an unquoted
    /// path, with nothing between them, as in `pkgs/net.busybox.busybox`.
    /// `keyword` is where the import's keyword is.
    fn import_path(&mut self, keyword: TextRange) {
        use SyntaxKind as K;
        if self.current() == K::StringOpen {
            self.start(K::ImportPath);
            self.string();
            self.finish();
            return;
        }
        if !is_path_token(self.current()) || self.line_break_before() {
            let span = self.current_span();
            let found = self.current().describe();
            self.report_with(|p| {
                Diagnostic::error(format!("expected a path, found {found}"), span).with_label(
                    p.span(keyword),
                    "an import names a directory, as in `libs/helpers`",
                )
            });
            return;
        }
        self.start(K::ImportPath);
        self.bump();
        while is_path_token(self.current()) && self.glued(0) {
            self.bump();
        }
        self.finish();
    }

    /// The trivia between the next significant token and the one after:
    /// whether there is any, and whether it holds a line break.
    fn gap_after_next(&self) -> (bool, bool) {
        self.gap_after(0)
    }

    /// The trivia between the significant token `n` after the next one and
    /// the one after it: whether there is any, and whether it holds a line
    /// break.
    fn gap_after(&self, n: usize) -> (bool, bool) {
        let (mut index, mut offset) = self.next_significant();
        let mut left = n;
        while index < self.tokens.len() {
            let token = self.tokens[index];
            if !token.kind.is_trivia() {
                if left == 0 {
                    break;
                }
                left -= 1;
            }
            offset += token.len;
            index += 1;
        }
        offset += self.tokens.get(index).map_or(0, |token| token.len);
        let (mut spaced, mut broken) = (false, false);
        for token in self.tokens.iter().skip(index + 1) {
            if !token.kind.is_trivia() {
                break;
            }
            spaced = true;
            let text = &self.text[offset as usize..(offset + token.len) as usize];
            if token.kind == SyntaxKind::Whitespace && line_breaks(text) > 0 {
                broken = true;
            }
            offset += token.len;
        }
        (spaced, broken)
    }

    /// `impl Trait for Type { … }` or `impl Type { … }`, with type
    /// parameters after `impl` if it has any, as in `impl<T> Describe for
    /// List<T> { … }`, and the word `default` before it if it is written.
    /// Returns its depth.
    fn impl_decl(&mut self) -> u32 {
        use SyntaxKind as K;
        self.start_declaration(K::ImplDecl);
        // The word `default`, if it is written.
        if self.current_text() == "default" {
            self.bump();
        }
        let keyword = self.current_range();
        // The word `impl`.
        self.bump();
        let mut depth = 1;
        if self.current() == K::Lt {
            depth = depth.max(self.type_param_list());
        }
        depth = depth.max(self.nested_type(keyword) + 1);
        if self.current() == K::ForKw {
            let word = self.current_range();
            self.bump();
            depth = depth.max(self.nested_type(word) + 1);
        }
        if self.too_deep {
            self.finish();
            return depth;
        }
        if self.current() == K::LBrace {
            depth = depth.max(self.member_list(false) + 1);
        } else {
            self.report_with(|p| {
                let (span, found) = p.expected_place();
                Diagnostic::error(format!("expected `{{`{found}"), span)
                    .with_label(p.span(keyword), "`impl` needs its methods in braces")
            });
        }
        self.finish();
        depth
    }

    /// `{ fn … }`: the members of a trait, if `in_trait` is set, or of an
    /// `impl` block, separated as statements are. Each is a definition,
    /// perhaps `static` or `extern`; a trait's need no bodies. Returns its
    /// depth.
    fn member_list(&mut self, in_trait: bool) -> u32 {
        use SyntaxKind as K;
        let open = self.current_range();
        self.start(K::MemberList);
        self.bump();
        let inner = self.bracketed(K::RBrace, true, |parser| {
            parser.nested(|parser| {
                let mut deepest = 0;
                while !parser.too_deep {
                    match parser.current() {
                        K::Eof | K::RBrace => break,
                        K::Semicolon => {
                            parser.bump();
                            continue;
                        }
                        K::Comma => {
                            parser.comma_separator();
                            continue;
                        }
                        kind if is_closing(kind) => break,
                        _ if parser.bracket_ends() => break,
                        _ => {}
                    }
                    let before = parser.tokens.position();
                    if parser.current() == K::Pound {
                        deepest = deepest.max(parser.properties_before());
                        if parser.properties.is_some() {
                            let is_member = parser.current() == K::FnKw
                                || (parser.current() == K::Ident
                                    && matches!(parser.current_text(), "static" | "extern"))
                                || parser.kinded_def_at(0);
                            if !is_member {
                                parser.properties = None;
                            }
                        }
                    }
                    let is_static =
                        parser.current() == K::Ident && parser.current_text() == "static";
                    let extern_kind = parser.extern_at(0);
                    if matches!(extern_kind, Some(Extern::Fn | Extern::Incomplete)) {
                        deepest = deepest.max(parser.extern_declaration(0));
                    } else if parser.current() == K::FnKw || (is_static && parser.nth(1) == K::FnKw)
                    {
                        let mode = if in_trait {
                            FnMode::TraitMember
                        } else {
                            FnMode::Definition
                        };
                        deepest = deepest.max(parser.fn_def(mode));
                    } else if parser.current().is_name() && parser.kinded_def_at(0) {
                        let mode = if in_trait {
                            FnMode::KindedMember
                        } else {
                            FnMode::Kinded
                        };
                        deepest = deepest.max(parser.fn_def(mode));
                    } else if is_static {
                        let at = parser.current_span();
                        if in_trait {
                            parser.report_with(|_| {
                                Diagnostic::error("a trait cannot declare a static value", at)
                            });
                        }
                        deepest = deepest.max(parser.static_value());
                    } else {
                        let span = parser.current_span();
                        let message = if in_trait {
                            "a trait holds only definitions, written with `fn`"
                        } else {
                            "an `impl` block holds functions and static values"
                        };
                        parser.report_with(|p| {
                            Diagnostic::error(message, span).with_note(format!(
                                "found {}, where a definition belongs",
                                p.current().describe()
                            ))
                        });
                        parser.skip_rest_of_statement();
                    }
                    if parser.tokens.position() == before {
                        parser.bump_error();
                    }
                    parser.end_of_statement();
                }
                Some(deepest)
            })
        });
        if !self.too_deep {
            self.close(open, K::RBrace);
        }
        self.finish();
        inner.unwrap_or(0) + 1
    }

    /// `static name = value` in an `impl`.
    fn static_value(&mut self) -> u32 {
        use SyntaxKind as K;
        self.start_declaration(K::StaticValue);
        self.bump();
        if !self.current().is_name() {
            let at = self.current_span();
            self.report_with(|_| Diagnostic::error("expected a name after `static`", at));
            self.finish();
            return 1;
        }
        self.start(K::Name);
        self.name_token();
        self.finish();
        let equals = self.current_span();
        let depth = if self.current() == K::Eq {
            self.bump();
            let next_member = self.line_break_before()
                && (self.current() == K::FnKw
                    || (self.current() == K::Ident
                        && self.current_text() == "static"
                        && (self.nth(1) == K::FnKw || self.nth(1).is_name())));
            let value = if next_member {
                None
            } else {
                self.expression(0)
            };
            match value {
                Some(depth) => depth,
                None => {
                    self.expected_operand(equals.range);
                    0
                }
            }
        } else {
            self.report_with(|_| {
                Diagnostic::error("expected `=` before a static value's initializer", equals)
            });
            0
        };
        self.finish();
        depth + 1
    }

    /// Properties, `#[timeout(30)] #[tag("vm")]`, on their line or the
    /// lines before, then the declaration they are put on, whose node
    /// holds them first. Something else after them is reported, and parsed
    /// as a statement of its own. Returns the depth of the deepest.
    fn with_properties(&mut self, previous_end: Option<TextSize>) -> u32 {
        let depth = self.properties_before();
        if self.properties.is_none() {
            return depth;
        }
        if !self.declaration_here() {
            self.properties = None;
            let span = self.current_span();
            self.report_with(|_| {
                Diagnostic::error("a property can only be put on a declaration", span).with_note(
                    "a property is put on a definition, a type, an `impl` or a field, not on another statement",
                )
            });
        }
        depth.max(self.statement(previous_end))
    }

    /// Whether the statement that is next is a declaration, which can hold
    /// properties: a binding, a definition of any kind, a `defkind`, a
    /// property's declaration, a type or an `impl`. As
    /// [`Parser::statement`] tells them apart.
    fn declaration_here(&self) -> bool {
        use SyntaxKind as K;
        match self.current() {
            K::LetKw | K::MutKw => true,
            K::FnKw => self.nth(1) != K::At,
            K::Ident if self.type_decl_follows(0) || self.impl_follows() => true,
            K::Ident if self.import_follows() => false,
            K::Ident if self.current_text() == "extern" && self.extern_at(0).is_some() => true,
            K::Ident if self.current_text() == "static" => true,
            K::Ident if self.defkind_at(0) || self.property_at(0) => true,
            K::LBracket => self.bracket_then_eq(),
            K::Dollar => self.computed_entry_follows(),
            kind if kind.is_name() => {
                self.kinded_def_at(0)
                    || matches!(self.nth(1), K::Eq | K::Colon)
                    || self.dotted_declaration_follows(0)
            }
            _ => false,
        }
    }

    /// The properties written next, each `#[…]`, which the declaration
    /// after them will hold: [`Parser::properties`] is set to where they
    /// start, unless nothing follows them, which is reported. Returns the
    /// depth of the deepest.
    fn properties_before(&mut self) -> u32 {
        use SyntaxKind as K;
        self.skip_trivia();
        let checkpoint = self.builder.checkpoint();
        let first = self.current_range();
        let reported = self.diagnostics.len();
        let mut depth = 0;
        while self.current() == K::Pound && !self.too_deep {
            depth = depth.max(self.property_use());
        }
        let ends = matches!(self.current(), K::Eof | K::Semicolon)
            || is_closing(self.current())
            || Some(self.current()) == self.closer;
        if !ends {
            self.properties = Some(checkpoint);
        } else if self.diagnostics.len() == reported {
            // A property reported unfinished may have taken what followed
            // it, so nothing following it is not reported.
            let span = self.span(TextRange::new(first.start(), TextSize::new(self.offset)));
            self.report_with(|_| {
                Diagnostic::error("these properties are put on nothing", span)
                    .with_note("a property is written before the declaration it is put on")
            });
        }
        depth
    }

    /// `#[timeout(30)]`, `#[slow]` or `#[jig.timeout(30)]`: a property put
    /// on the declaration after it. Returns its depth.
    fn property_use(&mut self) -> u32 {
        use SyntaxKind as K;
        self.has_properties = true;
        self.start(K::PropertyUse);
        let pound = self.current_range();
        self.bump();
        // The lexer makes `#` a token of its own only before `[`.
        let open = self.current_range();
        self.bump();
        let depth = self.bracketed(K::RBracket, false, |parser| {
            parser.nested(|parser| {
                if !parser.current().is_name() {
                    parser.report_with(|p| {
                        let (span, found) = p.expected_place();
                        Diagnostic::error(format!("expected a property's name{found}"), span)
                            .with_label(p.span(pound), "a property is written `#[name(…)]`")
                    });
                    return Some(0);
                }
                // The property's name, perhaps read through fields, as in
                // `jig.timeout`.
                parser.skip_trivia();
                let checkpoint = parser.builder.checkpoint();
                parser.start(K::NameRef);
                parser.name_token();
                parser.finish();
                while parser.current() == K::Dot
                    && parser.glued(0)
                    && parser.nth(1).is_name()
                    && parser.glued(1)
                {
                    parser.start_at(checkpoint, K::FieldExpr);
                    parser.bump();
                    parser.start(K::NameRef);
                    parser.name_token();
                    parser.finish();
                    parser.finish();
                }
                if parser.current() != K::LParen {
                    return Some(1);
                }
                let args = parser.current_range();
                parser.start(K::ArgList);
                parser.bump();
                let inner = parser.bracketed(K::RParen, false, |parser| {
                    parser.nested(|parser| Some(parser.args()))
                });
                if !parser.too_deep {
                    parser.close(args, K::RParen);
                }
                parser.finish();
                Some(inner.unwrap_or(0) + 1)
            })
        });
        if !self.too_deep {
            self.close(open, K::RBracket);
        }
        self.finish();
        depth.unwrap_or(0) + 1
    }

    /// `property timeout(seconds: Int)` or `property repeated tag(name:
    /// String)`, perhaps after `let`: a property's declaration, which has
    /// parameters and no result or body. A result or a body is reported,
    /// and parsed so that what follows is not. Returns its depth.
    fn property_decl(&mut self) -> u32 {
        use SyntaxKind as K;
        self.has_properties = true;
        self.start_declaration(K::PropertyDecl);
        if self.current() == K::LetKw {
            self.bump();
        }
        let keyword = self.current_range();
        self.bump();
        if self.current() == K::Ident && self.current_text() == "repeated" && self.nth(1).is_name()
        {
            self.bump();
        }
        self.start(K::Name);
        self.name_token();
        self.finish();
        let mut depth = 0;
        if self.current() == K::Lt {
            depth = depth.max(self.type_param_list());
        }
        if self.current() == K::LParen {
            depth = depth.max(self.param_list());
        } else if !self.too_deep {
            self.report_with(|p| {
                let (span, found) = p.expected_place();
                Diagnostic::error(format!("expected `(`{found}"), span)
                    .with_note("a property's parameters are in parentheses, even if it has none")
            });
        }
        if matches!(self.current(), K::Colon | K::Arrow) && !self.line_break_before() {
            let at = self.current_range();
            self.report_with(|p| {
                Diagnostic::error("a property has no result", p.span(at)).with_label(
                    p.span(keyword),
                    "a property's value is an object of its arguments",
                )
            });
            self.bump();
            depth = depth.max(self.nested_type(at));
        }
        if self.current() == K::LBrace && !self.line_break_before() && !self.too_deep {
            let span = self.current_span();
            self.report_with(|p| {
                Diagnostic::error("a property has no body", span).with_label(
                    p.span(keyword),
                    "a property is declared like a function with no body",
                )
            });
            depth = depth.max(self.block().unwrap_or(0));
        }
        self.finish();
        depth + 1
    }

    langwright_syntax::productions! {
    /// `fn name(params): Type { … }`, with `-> Type` or `->` for a callable
    /// that may have effects, and the result's type left out if it is
    /// inferred, perhaps after `static`, or `extern`, with no body. A
    /// trait's members can leave out their bodies, so a body is reported
    /// missing only for a definition. In a trait, and in an `extern fn`,
    /// what follows `->` is always the result's type: `fn write(text:
    /// String) -> {}` gives `{}`, and has no body. Returns its depth.
        fn fn_def(mode: FnMode) -> u32 = mode => |p| { p.read_fn_def(mode) }
    }
    fn read_fn_def(&mut self, mode: FnMode) -> u32 {
        use SyntaxKind as K;
        let reported = self.diagnostics.len();
        if self.current() == K::LetKw {
            self.bump();
        }
        let keyword;
        let mut depth = 0;
        match mode {
            // The kind it is of: a name, or a member of an enum.
            FnMode::Kinded | FnMode::KindedMember => {
                let start = self.current_range().start();
                if self.nth(1) == K::ColonColon {
                    self.path(false);
                } else {
                    self.start(K::NameRef);
                    self.name_token();
                    self.finish();
                }
                keyword = TextRange::new(start, TextSize::new(self.offset));
            }
            FnMode::Kind => {
                keyword = self.current_range();
                self.bump();
            }
            FnMode::Definition | FnMode::TraitMember | FnMode::Extern => {
                if self.current() == K::Ident {
                    // The word `static` or `extern`.
                    self.bump();
                }
                if mode == FnMode::Extern {
                    depth = self.extern_provider();
                }
                keyword = self.current_range();
                self.bump();
            }
        }
        let what = match mode {
            FnMode::Kind => "`defkind` names the kind it defines",
            FnMode::Kinded | FnMode::KindedMember => {
                "a definition is written with its kind, then its name"
            }
            _ => "`fn` names the function it defines",
        };
        if self.dotted_name_follows(0, &[K::LParen, K::Lt]) {
            self.dotted_prefix();
        }
        if self.current().is_name() {
            self.start(K::Name);
            self.name_token();
            self.finish();
        } else if self.current() == K::Dollar {
            self.computed_name();
        } else {
            let span = self.current_span();
            let found = self.current().describe();
            self.report_with(|p| {
                Diagnostic::error(format!("expected a name, found {found}"), span)
                    .with_label(p.span(keyword), what)
            });
        }
        if self.current() == K::Lt {
            depth = depth.max(self.type_param_list());
        }
        if self.current() == K::LParen {
            depth = depth.max(self.param_list());
        } else if !self.too_deep {
            let span = self.current_span();
            let found = self.current().describe();
            self.report_with(|_| {
                Diagnostic::error(format!("expected `(`, found {found}"), span)
                    .with_note("a function's parameters are in parentheses, even if it has none")
            });
        }
        match self.current() {
            K::Colon => {
                let colon = self.current_range();
                self.bump();
                depth = depth.max(self.nested_type(colon));
            }
            K::Arrow => {
                let arrow = self.current_range();
                self.check_spacing(arrow);
                self.bump();
                // In a definition, `-> {` starts the body, unless another
                // `{` follows the matching `}`: then the first is an object
                // type. Elsewhere it is always the result's type.
                if !mode.needs_body() || self.current() != K::LBrace || self.brace_is_type() {
                    depth = depth.max(self.nested_type(arrow));
                }
            }
            _ => {}
        }
        depth = depth.max(self.throws_clause());
        if self.too_deep {
            return depth + 1;
        }
        // An `extern fn` has no body, so a block on the next line is a
        // statement of its own.
        if self.current() == K::LBrace && !(mode == FnMode::Extern && self.line_break_before()) {
            if mode == FnMode::Extern {
                let span = self.current_span();
                self.report_with(|p| {
                    Diagnostic::error("an `extern fn` has no body", span)
                        .with_label(p.span(keyword), "its host provides what it does")
                        .with_help("to write its body, declare it with `fn`, without `extern`")
                });
            }
            depth = depth.max(self.block().unwrap_or(0));
        } else if mode.needs_body()
            && !(self.diagnostics.len() > reported && self.line_break_before())
        {
            // A head reported unfinished, with the line ending after it,
            // is not reported again for the body it has yet to have.
            let label = match mode {
                FnMode::Kind => "`defkind` needs a body in braces",
                FnMode::Kinded => "a definition needs a body in braces",
                _ => "`fn` needs a body in braces",
            };
            self.report_with(|p| {
                let (span, found) = p.expected_place();
                Diagnostic::error(format!("expected `{{`{found}"), span)
                    .with_label(p.span(keyword), label)
            });
        }
        depth + 1
    }

    /// A type after the token at `after`, one level deeper. Returns its
    /// depth.
    fn nested_type(&mut self, after: TextRange) -> u32 {
        self.depth += 1;
        let depth = self
            .nested(|parser| Some(parser.type_expr(Some(after))))
            .unwrap_or(0);
        self.depth -= 1;
        depth
    }

    /// Whether the `{` that is next starts an object type: whether the
    /// token after its matching `}` is another `{` on the same line.
    fn brace_is_type(&self) -> bool {
        let (mut index, offset) = self.next_significant();
        // Where the token at `index` ends.
        let mut offset = offset as usize;
        let mut nesting = 0u32;
        while let Some(token) = self.tokens.get(index) {
            offset += token.len as usize;
            match token.kind {
                SyntaxKind::LBrace => nesting += 1,
                SyntaxKind::RBrace => {
                    nesting -= 1;
                    if nesting == 0 {
                        break;
                    }
                }
                _ => {}
            }
            index += 1;
        }
        for token in self.tokens.iter().skip(index + 1) {
            let text = &self.text[offset..offset + token.len as usize];
            offset += token.len as usize;
            match token.kind {
                SyntaxKind::Whitespace if line_breaks(text) > 0 => return false,
                kind if kind.is_trivia() => {}
                kind => return kind == SyntaxKind::LBrace,
            }
        }
        false
    }

    /// `(a: Int, b = 1, ...rest: Int)`: parameters, each a pattern, perhaps
    /// with a type and a default, and perhaps `escaping` or `...`. Returns
    /// its depth.
    fn param_list(&mut self) -> u32 {
        use SyntaxKind as K;
        let open = self.current_range();
        self.start(K::ParamList);
        self.bump();
        let inner = self.bracketed(K::RParen, false, |parser| {
            parser.nested(|parser| {
                let mut deepest = 0;
                while !parser.too_deep {
                    match parser.current() {
                        K::Eof | K::RParen => break,
                        kind if is_closing(kind) => break,
                        _ if parser.bracket_ends() => break,
                        _ => {}
                    }
                    let before = parser.tokens.position();
                    deepest = deepest.max(parser.param());
                    if parser.tokens.position() == before {
                        parser.bump_error();
                    }
                    match parser.current() {
                        K::Comma => parser.bump(),
                        K::Eof | K::RParen => break,
                        kind if is_closing(kind) => break,
                        _ if parser.bracket_ends() => break,
                        _ if parser.after_dot_left() => {}
                        kind => {
                            let span = parser.current_span();
                            parser.report_with(|_| {
                                Diagnostic::error(
                                    format!("expected `,` or `)`, found {}", kind.describe()),
                                    span,
                                )
                            });
                            parser.bump_error();
                        }
                    }
                }
                Some(deepest)
            })
        });
        if !self.too_deep {
            self.close(open, K::RParen);
        }
        self.finish();
        inner.unwrap_or(0) + 1
    }

    /// One parameter: `escaping`, `...`, a pattern, `: Type` and `=
    /// default`, each but the pattern only if written. Returns its depth.
    fn param(&mut self) -> u32 {
        use SyntaxKind as K;
        self.start(K::Param);
        // `escaping` is a word only here, before a parameter's name.
        if self.current() == K::Ident
            && self.current_text() == "escaping"
            && (self.nth(1).is_name() || self.nth(1) == K::Dot3)
        {
            self.bump();
        }
        if self.current() == K::Dot3 {
            self.bump();
        }
        let mut depth = self.pattern();
        if self.current() == K::Colon {
            depth = depth.max(self.type_annotation());
        }
        if self.current() == K::Eq {
            let eq = self.current_range();
            self.check_spacing(eq);
            self.bump();
            depth = depth.max(self.value(eq));
        }
        self.finish();
        depth
    }

    /// Whether the `(` that is next starts a lambda's parameters: whether
    /// the token after its matching `)` is `=>`.
    fn parenthesized_params(&self) -> bool {
        let (mut index, _) = self.next_significant();
        let mut nesting = 0u32;
        while let Some(token) = self.tokens.get(index) {
            match token.kind {
                kind if is_opening(kind) => nesting += 1,
                kind if is_closing(kind) => {
                    nesting = nesting.saturating_sub(1);
                    if nesting == 0 {
                        break;
                    }
                }
                _ => {}
            }
            index += 1;
        }
        self.tokens
            .iter()
            .skip(index + 1)
            .find(|token| !token.kind.is_trivia())
            .is_some_and(|token| token.kind == SyntaxKind::FatArrow)
    }

    /// `x => body` or `(a, b) => body`, where the body is an expression, a
    /// block, or an assignment to a name. Returns its depth.
    fn lambda(&mut self) -> u32 {
        use SyntaxKind as K;
        self.start(K::LambdaExpr);
        let reported = self.diagnostics.len();
        let mut depth = if self.current() == K::LParen {
            self.param_list()
        } else {
            // One parameter, without parentheses.
            self.start(K::ParamList);
            self.start(K::Param);
            self.start(K::Name);
            self.name_token();
            self.finish();
            self.finish();
            self.finish();
            1
        };
        let arrow = self.current_range();
        if !self.lambda_arrow(reported) {
            self.finish();
            return depth + 1;
        }
        self.depth += 1;
        // An assignment to a name can be a body too: `x => total += x`.
        let body = if self.current().is_name() && is_assignment_operator(self.nth(1)) {
            self.nested(|parser| Some(parser.assignment()))
        } else {
            self.nested(|parser| parser.expression(0))
        };
        self.depth -= 1;
        if body.is_none() && !self.too_deep {
            self.expected_operand(arrow);
        }
        depth = depth.max(body.unwrap_or(0));
        self.finish();
        depth + 1
    }

    /// Takes the `=>` after a lambda's parameters, if it is next. Returns
    /// whether it was.
    ///
    /// The lookahead that found the parameters found a `=>` after them, but
    /// parsing them can take more than it did: a `(` closed by a bracket of
    /// another kind is taken to the `)` that closes it, past the `=>`, and
    /// a block in a default value to its `}`. Either reports an error,
    /// which explains the missing `=>`, so it is reported only if none was
    /// since `reported` diagnostics had been.
    fn lambda_arrow(&mut self, reported: usize) -> bool {
        if self.current() != SyntaxKind::FatArrow {
            if self.diagnostics.len() == reported {
                let span = self.current_span();
                let found = self.current().describe();
                self.report_with(|_| {
                    Diagnostic::error(format!("expected `=>`, found {found}"), span)
                });
            }
            return false;
        }
        let arrow = self.current_range();
        self.check_spacing(arrow);
        self.bump();
        true
    }

    /// `return` and the value it gives, if one follows on its line.
    /// Returns its depth.
    fn return_expr(&mut self) -> u32 {
        self.start(SyntaxKind::ReturnExpr);
        self.bump();
        let mut depth = 1;
        if starts_expression(self.current())
            && !self.line_break_before()
            && Some(self.current()) != self.closer
        {
            self.depth += 1;
            depth += self.nested(|parser| parser.expression(0)).unwrap_or(0);
            self.depth -= 1;
        }
        self.finish();
        depth
    }

    /// The expression after `keyword`, which extends as far as it can, one
    /// level deeper. Reports it if there is none. Returns its depth.
    fn keyword_operand(&mut self, keyword: TextRange) -> u32 {
        self.depth += 1;
        let operand = self.nested(|parser| parser.expression(0));
        self.depth -= 1;
        if operand.is_none() && !self.too_deep {
            self.expected_operand(keyword);
        }
        operand.unwrap_or(0)
    }

    /// `throw`, `try` or `assert`, whichever is next. Kept out of
    /// [`primary`](Self::primary), which nests, so that its frame stays
    /// small. Returns its depth.
    #[inline(never)]
    fn failure_expr(&mut self) -> u32 {
        match self.current() {
            SyntaxKind::ThrowKw => self.throw_expr(),
            SyntaxKind::AbortKw => self.abort_expr(),
            SyntaxKind::TryKw => self.try_expr(),
            _ => self.assert_expr(),
        }
    }

    /// `throw error`, and `from cause` after it on its line. `from` is a
    /// keyword only there. Returns its depth.
    fn throw_expr(&mut self) -> u32 {
        self.start(SyntaxKind::ThrowExpr);
        let keyword = self.current_range();
        self.bump();
        let mut depth = self.keyword_operand(keyword);
        if !self.too_deep
            && self.current() == SyntaxKind::Ident
            && self.current_text() == "from"
            && !self.line_break_before()
        {
            let from = self.current_range();
            self.bump();
            depth = depth.max(self.keyword_operand(from));
        }
        self.finish();
        depth + 1
    }

    /// `abort reason`. Returns its depth.
    fn abort_expr(&mut self) -> u32 {
        self.start(SyntaxKind::AbortExpr);
        let keyword = self.current_range();
        self.bump();
        let depth = self.keyword_operand(keyword);
        self.finish();
        depth + 1
    }

    /// `try value`, and the `catch` after it, which can start the next
    /// line. Both sides extend as far as they can. Returns its depth.
    fn try_expr(&mut self) -> u32 {
        use SyntaxKind as K;
        self.start(K::TryExpr);
        let keyword = self.current_range();
        self.bump();
        let mut depth = self.keyword_operand(keyword);
        if !self.too_deep && self.current() == K::CatchKw {
            self.start(K::CatchClause);
            let catch = self.current_range();
            self.bump();
            // A name and a brace after it on its line start the arms.
            let arms = self.current().is_name()
                && self.nth(1) == K::LBrace
                && !self.no_block
                && !self.brace_on_next_line();
            if arms {
                self.start(K::Name);
                self.name_token();
                self.finish();
                let open = self.current_range();
                self.bump();
                let inner = self.bracketed(K::RBrace, true, |parser| {
                    parser.nested(|parser| Some(parser.match_arms()))
                });
                depth = depth.max(inner.unwrap_or(0) + 1);
                if !self.too_deep {
                    self.close(open, K::RBrace);
                }
            } else {
                depth = depth.max(self.keyword_operand(catch));
            }
            self.finish();
        }
        self.finish();
        depth + 1
    }

    /// Whether a line break separates the token after the next one from
    /// the next one.
    fn brace_on_next_line(&self) -> bool {
        let (index, offset) = self.next_significant();
        let Some(next) = self.tokens.get(index) else {
            return false;
        };
        let mut offset = (offset + next.len) as usize;
        for token in self.tokens[index + 1..]
            .iter()
            .take_while(|token| token.kind.is_trivia())
        {
            let text = &self.text[offset..offset + token.len as usize];
            offset += token.len as usize;
            if token.kind == SyntaxKind::Whitespace && line_breaks(text) > 0 {
                return true;
            }
        }
        false
    }

    /// `assert condition`, and a message after a comma, unless the comma
    /// separates a call's arguments or a list's items. Returns its depth.
    fn assert_expr(&mut self) -> u32 {
        self.start(SyntaxKind::AssertExpr);
        let keyword = self.current_range();
        self.bump();
        let mut depth = self.keyword_operand(keyword);
        let separates = matches!(self.closer, Some(SyntaxKind::RParen | SyntaxKind::RBracket));
        if !self.too_deep && self.current() == SyntaxKind::Comma && !separates {
            let comma = self.current_range();
            self.bump();
            depth = depth.max(self.keyword_operand(comma));
        }
        self.finish();
        depth + 1
    }

    /// `throws E`, after a definition's or a callable type's result, if it
    /// is next on the line. `throws` is a keyword only there. Returns its
    /// depth.
    fn throws_clause(&mut self) -> u32 {
        if self.too_deep
            || self.current() != SyntaxKind::Ident
            || self.current_text() != "throws"
            || self.line_break_before()
        {
            return 0;
        }
        self.start(SyntaxKind::ThrowsClause);
        let keyword = self.current_range();
        self.bump();
        // In a definition's head, a `{` starts the body.
        let outer = std::mem::replace(&mut self.no_block, true);
        let depth = self.nested_type(keyword);
        self.no_block = outer;
        self.finish();
        depth + 1
    }

    /// The arguments of a call of what has been parsed since `checkpoint`,
    /// and a block after them on the same line, if there is one. Returns
    /// the depth of the arguments.
    fn call(&mut self, checkpoint: rowan::Checkpoint) -> u32 {
        use SyntaxKind as K;
        self.start_at(checkpoint, K::CallExpr);
        let open = self.current_range();
        self.start(K::ArgList);
        self.bump();
        let inner = self.bracketed(K::RParen, false, |parser| {
            parser.nested(|parser| Some(parser.args()))
        });
        if !self.too_deep {
            self.close(open, K::RParen);
        }
        self.finish();
        let mut depth = inner.unwrap_or(0) + 1;
        // A trailing block, which is never the body of an `if` or a loop.
        if self.current() == K::LBrace
            && !self.no_block
            && !self.line_break_before()
            && !self.too_deep
        {
            depth = depth.max(self.trailing_block());
        }
        self.finish();
        depth
    }

    /// A call's arguments, up to its `)`: values, `name = value`, and
    /// `...list`. Returns the depth of the deepest.
    fn args(&mut self) -> u32 {
        use SyntaxKind as K;
        let mut deepest = 0;
        while !self.too_deep {
            match self.current() {
                K::Eof | K::RParen => break,
                kind if is_closing(kind) => break,
                _ if self.bracket_ends() => break,
                K::Dot3 => {
                    self.start(K::Spread);
                    let dots = self.current_range();
                    self.bump();
                    deepest = deepest.max(self.value(dots));
                    self.finish();
                }
                kind if kind.is_name() && self.nth(1) == K::Eq => {
                    self.start(K::NamedArg);
                    self.start(K::Name);
                    self.name_token();
                    self.finish();
                    let eq = self.current_range();
                    self.check_spacing(eq);
                    self.bump();
                    deepest = deepest.max(self.value(eq));
                    self.finish();
                }
                _ => {
                    let before = self.tokens.position();
                    deepest = deepest.max(self.expression(0).unwrap_or(0));
                    if self.tokens.position() == before {
                        self.bump_error();
                    }
                }
            }
            match self.current() {
                K::Comma => self.bump(),
                K::Eof | K::RParen => break,
                kind if is_closing(kind) => break,
                _ if self.bracket_ends() => break,
                // The line after a dot left without a name starts the
                // next argument.
                _ if self.after_dot_left() => {}
                kind => {
                    let span = self.current_span();
                    self.report_with(|_| {
                        Diagnostic::error(
                            format!("expected `,` or `)`, found {}", kind.describe()),
                            span,
                        )
                    });
                    self.bump_error();
                }
            }
        }
        deepest
    }

    /// A block after a call's parentheses, which can start by declaring
    /// parameters as a lambda does: `{ x => … }` or `{ (a, b) => … }`.
    /// Returns its depth.
    fn trailing_block(&mut self) -> u32 {
        use SyntaxKind as K;
        let open = self.current_range();
        self.start(K::BlockExpr);
        self.bump();
        let inner = self.bracketed(K::RBrace, true, |parser| {
            parser.nested(|parser| {
                let mut depth = 0;
                let params = (parser.current().is_name() && parser.nth(1) == K::FatArrow)
                    || (parser.current() == K::LParen && parser.parenthesized_params());
                if params {
                    let reported = parser.diagnostics.len();
                    depth = if parser.current() == K::LParen {
                        parser.param_list()
                    } else {
                        parser.start(K::ParamList);
                        parser.start(K::Param);
                        parser.start(K::Name);
                        parser.name_token();
                        parser.finish();
                        parser.finish();
                        parser.finish();
                        1
                    };
                    parser.lambda_arrow(reported);
                }
                Some(depth.max(parser.statements()))
            })
        });
        if !self.too_deep {
            self.close(open, K::RBrace);
        }
        self.finish();
        inner.unwrap_or(0) + 1
    }

    /// Reports that the name `dot` reads is missing: the `.` or `?.` before
    /// a field's name, or the `::` before a member's. Kept out of
    /// [`operand`](Self::operand), which nests, so that its frame stays
    /// small.
    ///
    /// If the dot ends its line, the name on the next line may be the one
    /// meant, written after a dot that belongs at the start of its line,
    /// so the fix moves the dot there. That line is left to start what
    /// follows, and a missing `,` or closer before it is not reported too.
    /// `declared` is set for the `::` in a type declaration's name.
    #[cold]
    fn missing_name(&mut self, dot: TextRange, declared: bool) {
        let kind = self.current();
        let text = self.text;
        let dot_text = &text[dot];
        let wanted = if dot_text == "::" {
            "a member's name"
        } else {
            "a field name"
        };
        if kind == SyntaxKind::Eof || !self.line_break_before() {
            self.report_with(|p| {
                let (span, found) = p.expected_place();
                Diagnostic::error(format!("expected {wanted} after `{dot_text}`{found}"), span)
            });
            // A number in a field's place, as in `a.1`, is taken with the
            // error rather than reported again.
            if dot_text != "::" && matches!(kind, SyntaxKind::IntNumber | SyntaxKind::FloatNumber) {
                self.bump_error();
            }
            return;
        }
        self.dot_left = Some(self.next_significant().0);
        let fix = self.name_could_follow(dot_text, declared);
        self.report_with(|p| {
            let (span, _) = p.expected_place();
            let diagnostic =
                Diagnostic::error(format!("expected {wanted} after `{dot_text}`"), span);
            if !fix {
                return diagnostic;
            }
            let diagnostic = diagnostic.with_help(if dot_text == "::" {
                "a member is written with `::` on the line of its name"
            } else {
                "a field access is written with the dot on the line of the name"
            });
            // The dot goes, with any space after it on its line.
            let rest = &p.text[usize::from(dot.end())..];
            let after = rest.trim_start_matches([' ', '\t']);
            let gone = if after.starts_with(['\n', '\r']) {
                TextRange::new(dot.start(), TextSize::of(p.text) - TextSize::of(after))
            } else {
                dot
            };
            let next = TextRange::empty(p.current_range().start());
            diagnostic.with_edits(
                format!("move the `{dot_text}` to the start of the next line"),
                vec![
                    Edit::new(p.span(gone), ""),
                    Edit::new(p.span(next), dot_text),
                ],
                Applicability::Possible,
            )
        });
    }

    /// Whether the next token starts the line after a dot left without a
    /// name, which has been reported.
    fn after_dot_left(&self) -> bool {
        self.dot_left == Some(self.next_significant().0)
    }

    /// Whether the next token, which starts a line, could be the name
    /// `dot` reads: a name, or for a field a computed one, which does not
    /// start a declaration, or a binding or a lambda unless the name is
    /// `declared`, so that an `=` can follow it.
    fn name_could_follow(&self, dot: &str, declared: bool) -> bool {
        use SyntaxKind as K;
        let kind = self.current();
        let name = kind.is_name() || (kind == K::Dollar && dot != "::");
        if !name || self.declaration_follows() {
            return false;
        }
        let starts_statement = matches!(self.nth(1), K::Eq | K::Colon | K::FatArrow)
            || is_assignment_operator(self.nth(1))
            || self.dotted_declaration_follows(0)
            || (kind == K::Dollar && self.computed_entry_follows());
        declared || !starts_statement
    }

    /// A literal, name, or parenthesized, block or negated expression.
    fn primary(&mut self) -> Option<u32> {
        use SyntaxKind as K;
        match self.current() {
            // `fn@boots`, which names a function as no function is named,
            // and is reported, with a fix.
            K::FnKw if self.nth(1) == K::At && self.glued(1) => {
                self.start(K::KindedName);
                self.bump();
                self.kinded_tail();
                self.finish();
                Some(1)
            }
            // A line that starts a declaration is not the operand of the
            // line before, which is unfinished.
            K::FnKw | K::LetKw | K::MutKw | K::Ident | K::QuotedIdent | K::Pound
                if self.declaration_starts_line() =>
            {
                None
            }
            K::IntNumber | K::FloatNumber => {
                self.number();
                Some(1)
            }
            K::TrueKw | K::FalseKw | K::NoneKw => {
                self.start(K::Literal);
                self.bump();
                self.finish();
                Some(1)
            }
            kind if kind.is_name() && self.nth(1) == K::FatArrow => Some(self.lambda()),
            K::Ident if self.current_text() == "type" && self.type_value_follows() => {
                Some(self.type_value())
            }
            // Keep `parallel` available as a normal identifier outside
            // this form, including in `if parallel { ... }`.
            K::Ident
                if !self.no_block
                    && self.current_text() == "parallel"
                    && self.nth(1) == K::LBrace
                    && self.gap_after_next() == (true, false) =>
            {
                self.start(K::ParallelExpr);
                let keyword = self.current_range();
                self.bump();
                let depth = self.body(keyword);
                self.finish();
                Some(depth + 1)
            }
            kind if kind.is_name() && self.nth(1) == K::ColonColon => {
                self.skip_trivia();
                let checkpoint = self.builder.checkpoint();
                let depth = self.path(false);
                self.kinded_after(checkpoint, K::KindedName);
                Some(depth)
            }
            K::TypeofKw => {
                self.start(K::TypeofExpr);
                let keyword = self.current_range();
                self.bump();
                self.depth += 1;
                let operand = self.nested(|parser| parser.operand());
                self.depth -= 1;
                if operand.is_none() && !self.too_deep {
                    self.expected_operand(keyword);
                }
                self.finish();
                Some(operand.unwrap_or(0) + 1)
            }
            kind if kind.is_name() => {
                self.skip_trivia();
                let checkpoint = self.builder.checkpoint();
                self.start(K::NameRef);
                self.name_token();
                self.finish();
                self.kinded_after(checkpoint, K::KindedName);
                Some(1)
            }
            K::StringTag | K::StringOpen => Some(self.string()),
            K::LParen if self.parenthesized_params() => Some(self.lambda()),
            K::LParen => self.parenthesized(),
            K::ReturnKw => Some(self.return_expr()),
            K::ThrowKw | K::AbortKw | K::TryKw | K::AssertKw => Some(self.failure_expr()),
            K::ThisKw => {
                self.start(K::ThisExpr);
                self.bump();
                self.finish();
                Some(1)
            }
            K::LBrace if self.no_block => None,
            K::LBrace => self.block(),
            K::IfKw => Some(self.if_expr()),
            K::MatchKw => Some(self.match_expr()),
            K::ForKw => Some(self.for_expr()),
            K::WhileKw => Some(self.while_expr()),
            K::BreakKw | K::ContinueKw => {
                let kind = if self.current() == K::BreakKw {
                    K::BreakExpr
                } else {
                    K::ContinueExpr
                };
                self.start(kind);
                self.bump();
                self.finish();
                Some(1)
            }
            K::LBracket => Some(self.list()),
            K::Minus => Some(self.prefix(NEGATION_POWER)),
            K::NotKw => Some(self.prefix(NOT_POWER)),
            K::Dollar => {
                self.dollar();
                Some(1)
            }
            K::Eof => None,
            kind if Some(kind) == self.closer => None,
            _ if self.bracket_ends() => None,
            _ => self.skip_to_operand(),
        }
    }

    /// Reports `$` where an expression belongs, and takes it with the
    /// name or parenthesized expression after it: a computed name names a
    /// field, never a binding. After a dot left at the end of the line
    /// before, it is the field that dot meant, and the dot's error covers
    /// it.
    fn dollar(&mut self) {
        let span = self.current_span();
        if !self.after_dot_left() {
            self.report_with(|_| {
                Diagnostic::error("a computed name can only name a field", span)
                    .with_note(
                        "`$` computes a field's name from a string, where a field is read, as in `obj.$key`, or declared, as in `$key = 1`",
                    )
            });
        }
        self.start(SyntaxKind::Error);
        self.bump();
        match self.current() {
            kind if kind.is_name() => self.bump(),
            SyntaxKind::LParen => {
                self.parenthesized();
            }
            _ => {}
        }
        self.finish();
    }

    /// After what names a kind, `@` and a definition's name, as in
    /// `test@boots`, `Toolchain::C@gcc` or `lib.test@boots`: wraps what
    /// was parsed since `checkpoint` and them in a `node`. `@` touches the
    /// names on each side. Nothing if `@` does not follow.
    fn kinded_after(&mut self, checkpoint: rowan::Checkpoint, node: SyntaxKind) {
        if self.current() != SyntaxKind::At || !self.glued(0) {
            return;
        }
        self.start_at(checkpoint, node);
        self.kinded_tail();
        self.finish();
    }

    /// `@boots` or `@dev.peios.installerd`: `@`, then a definition's name,
    /// whole, with the dots of a dotted one, each touching the names on its
    /// sides.
    fn kinded_tail(&mut self) {
        let at = self.current_range();
        self.bump();
        if !(self.current().is_name() && self.glued(0)) {
            self.report_with(|p| {
                let (span, found) = p.expected_place();
                Diagnostic::error(
                    format!("expected a definition's name after `@`{found}"),
                    span,
                )
                .with_label(
                    p.span(at),
                    "`@` is written between a kind and a definition's name, as in `test@boots`",
                )
            });
            return;
        }
        self.name_token();
        while self.current() == SyntaxKind::Dot
            && self.glued(0)
            && self.nth(1).is_name()
            && self.glued(1)
        {
            self.bump();
            self.name_token();
        }
    }

    /// `A::B`: a member of an enum, named by its enum's name and its own.
    /// If `dots` is set, as in a type, names before it can be joined by
    /// dots, which read a field: `util.Version`, `util.Toolchain::C`.
    /// Returns its depth.
    fn path(&mut self, dots: bool) -> u32 {
        self.start(SyntaxKind::Path);
        self.start(SyntaxKind::NameRef);
        self.name_token();
        self.finish();
        let mut members = false;
        loop {
            match self.current() {
                SyntaxKind::Dot
                    if dots
                        && !members
                        && self.glued(0)
                        && self.nth(1).is_name()
                        && self.glued(1) => {}
                SyntaxKind::ColonColon => members = true,
                _ => break,
            }
            let dot = self.current_range();
            self.bump();
            if self.current().is_name() && !self.line_break_before() {
                self.start(SyntaxKind::NameRef);
                self.name_token();
                self.finish();
            } else {
                self.missing_name(dot, false);
                break;
            }
        }
        self.finish();
        1
    }

    /// Whether the word `type` that is next writes a type as a value, as
    /// in `f(type { width: Int })`: what follows it on its line starts a
    /// type, and a bracket is set apart by a space, since `type[0]` and
    /// `type(x)` use a binding named `type`.
    fn type_value_follows(&self) -> bool {
        use SyntaxKind as K;
        let (index, _) = self.next_significant();
        let Some(next) = self.tokens.get(index + 1) else {
            return false;
        };
        if !next.kind.is_trivia() {
            return false;
        }
        let mut offset: u32 = self.current_range().end().into();
        for token in &self.tokens[index + 1..] {
            let text = &self.text[offset as usize..(offset + token.len) as usize];
            offset += token.len;
            match token.kind {
                K::Whitespace if line_breaks(text) > 0 => return false,
                kind if kind.is_trivia() => {}
                K::Minus => return false,
                kind => return starts_type(kind),
            }
        }
        false
    }

    /// `type T`: a type written as a value. Returns its depth.
    fn type_value(&mut self) -> u32 {
        self.start(SyntaxKind::TypeValue);
        let keyword = self.current_range();
        self.bump();
        self.depth += 1;
        let ty = self.nested(|parser| Some(parser.type_expr(Some(keyword))));
        self.depth -= 1;
        self.finish();
        ty.unwrap_or(0) + 1
    }

    /// A prefix operator and its operand, which binds at least as tightly as
    /// `power`. Returns the depth of the whole.
    fn prefix(&mut self, power: u8) -> u32 {
        let symbol = self.current().describe();
        self.start(SyntaxKind::PrefixExpr);
        self.bump();
        self.depth += 1;
        let operand = self.nested(|parser| parser.expression(power));
        self.depth -= 1;
        if operand.is_none() && !self.too_deep {
            let span = self.current_span();
            let found = self.current().describe();
            self.report_with(|_| {
                Diagnostic::error(
                    format!("expected an expression after {symbol}, found {found}"),
                    span,
                )
            });
        }
        self.finish();
        operand.unwrap_or(0) + 1
    }

    /// Reports the tokens before the next one that can start an expression,
    /// wraps them in an error node, and parses the operand after them.
    fn skip_to_operand(&mut self) -> Option<u32> {
        let kind = self.current();
        let range = self.current_range();
        let message = if kind == SyntaxKind::ErrorToken {
            format!("`{}` is not part of the language", self.current_text())
        } else {
            format!("expected an expression, found {}", kind.describe())
        };
        self.report_with(|p| Diagnostic::error(message, p.span(range)));

        self.start(SyntaxKind::Error);
        loop {
            self.bump();
            let next = self.current();
            let stops = next == SyntaxKind::Eof
                || Some(next) == self.closer
                || starts_expression(next)
                || (self.lines_matter && self.line_break_before())
                || self.bracket_ends();
            if stops {
                break;
            }
        }
        self.finish();

        // Having reported the error, the error node stands for the operand,
        // so that callers do not report it missing as well.
        if starts_expression(self.current()) && !(self.lines_matter && self.line_break_before()) {
            self.operand()
        } else {
            Some(0)
        }
    }

    fn number(&mut self) {
        self.check_number();
        self.start(SyntaxKind::Literal);
        self.bump();
        self.finish();
    }

    /// Reports the number that is next if it is malformed.
    fn check_number(&mut self) {
        let range = self.current_range();
        if let Err(error) = parse_number(self.current_text()) {
            let at = error.range + range.start();
            self.report_with(|p| {
                let mut diagnostic = Diagnostic::error(error.message, p.span(at));
                if at != range {
                    diagnostic = diagnostic.with_label(p.span(range), "in this number");
                }
                if let Some(help) = error.help {
                    diagnostic = diagnostic.with_help(help);
                }
                diagnostic
            });
        }
    }

    /// A string: its tag, if any, its quotes, and the text and
    /// interpolations between them. Returns its depth.
    fn string(&mut self) -> u32 {
        use SyntaxKind as K;
        self.start(K::StringExpr);
        let raw = self.current() == K::StringTag && matches!(self.current_text(), "r" | "re");
        if self.current() == K::StringTag {
            self.bump();
        }
        let open = self.current_range();
        let quotes = open.len();
        self.bump();
        let mut depth = 1;
        loop {
            match self.current() {
                K::StringContent => {
                    if !raw {
                        self.check_string_text();
                    }
                    self.bump();
                }
                K::InterpOpen => {
                    depth = depth.max(self.interpolation() + 1);
                    if self.too_deep {
                        break;
                    }
                }
                K::StringClose => {
                    let close = self.current_range();
                    if close.len() > quotes {
                        self.report_with(|p| {
                            Diagnostic::error(
                                "this string closes with more quotes than it opens with",
                                p.span(close),
                            )
                            .with_label(p.span(open), "it opens here")
                            .with_help(
                                "to end the text with a quote, escape it as `\\\"`, \
                                 or open and close the string with more quotes",
                            )
                        });
                    }
                    self.bump();
                    break;
                }
                _ => {
                    self.report_with(|p| {
                        let note = if p.current() == K::Eof {
                            "a string can span lines, so it runs to the end of the file"
                        } else {
                            "a string can span lines, but one never closed is taken to end with its line"
                        };
                        Diagnostic::error("this string is never closed", p.span(open))
                            .with_note(note)
                    });
                    break;
                }
            }
        }
        self.finish();
        depth
    }

    /// Reports what is wrong with the string text that is next.
    fn check_string_text(&mut self) {
        let start = self.current_range().start();
        for error in check_text(self.current_text()) {
            let span = self.span(error.range + start);
            self.report_with(|_| {
                let mut diagnostic = Diagnostic::error(error.message, span);
                if let Some(help) = error.help {
                    diagnostic = diagnostic.with_help(help);
                }
                if let Some(fix) = error.fix {
                    diagnostic = if fix.certain {
                        diagnostic.with_suggestion(fix.message, span, fix.replacement)
                    } else {
                        diagnostic.with_possible_suggestion(fix.message, span, fix.replacement)
                    };
                }
                diagnostic
            });
        }
    }

    /// `{expression}` in a string. Returns its depth.
    fn interpolation(&mut self) -> u32 {
        let open = self.current_range();
        self.start(SyntaxKind::Interpolation);
        self.bump();
        // An interpolation the lexer closes is followed by the string's
        // text, so nothing but its own closer can end it: the brackets
        // outside it do not count inside it.
        let sealed = self
            .brackets
            .closer_of(self.tokens.position() - 1)
            .is_some();
        let outer = if sealed {
            std::mem::take(&mut self.open)
        } else {
            self.open
        };
        let inner = self.bracketed(SyntaxKind::InterpClose, false, |parser| {
            parser.nested(|parser| parser.expression(0))
        });
        if self.too_deep {
            self.open = outer;
            self.finish();
            return inner.unwrap_or(0) + 1;
        }
        if inner.is_none() && !self.unfinished(SyntaxKind::InterpClose) {
            let span = self.current_span();
            let found = self.current().describe();
            self.report_with(|p| {
                Diagnostic::error(format!("expected an expression, found {found}"), span)
                    .with_label(p.span(open), "this `{` starts an interpolation")
                    .with_help("to write a brace in a string, double it: `{{`")
            });
        }
        self.close(open, SyntaxKind::InterpClose);
        self.open = outer;
        self.finish();
        inner.unwrap_or(0) + 1
    }

    /// The rest of a range whose start, if any, has been parsed since
    /// `checkpoint`: its operator and its end, which binds at least as
    /// tightly as `power`. Returns the end's depth.
    fn range_end(&mut self, checkpoint: rowan::Checkpoint, power: u8) -> u32 {
        self.start_at(checkpoint, SyntaxKind::RangeExpr);
        let operator = self.current_range();
        let inclusive = self.current() == SyntaxKind::Dot2Eq;
        self.bump();
        let has_end =
            starts_expression(self.current()) && !(self.lines_matter && self.line_break_before());
        let end = if has_end {
            self.depth += 1;
            let end = self.nested(|parser| parser.expression(power));
            self.depth -= 1;
            end
        } else {
            None
        };
        if end.is_none() && !self.too_deep {
            if inclusive {
                self.report_with(|p| {
                    Diagnostic::error("`..=` needs an end", p.span(operator))
                        .with_note("`..=` includes its end, so it must have one")
                });
            } else if !self.in_index {
                self.expected_operand(operator);
            }
        }
        self.finish();
        end.unwrap_or(0)
    }

    /// `[a, b, ...rest]`. Returns its depth.
    fn list(&mut self) -> u32 {
        let open = self.current_range();
        self.start(SyntaxKind::ListExpr);
        self.bump();
        let inner = self.bracketed(SyntaxKind::RBracket, false, |parser| {
            parser.nested(|parser| Some(parser.list_items()))
        });
        if !self.too_deep {
            self.close(open, SyntaxKind::RBracket);
        }
        self.finish();
        inner.unwrap_or(0) + 1
    }

    /// The items of a list, up to its `]`. Returns the depth of the
    /// deepest.
    fn list_items(&mut self) -> u32 {
        use SyntaxKind as K;
        let mut deepest = 0;
        while !self.too_deep {
            match self.current() {
                K::Eof | K::RBracket => break,
                kind if is_closing(kind) => break,
                _ if self.bracket_ends() => break,
                K::Comma => {
                    let span = self.current_span();
                    self.report_with(|_| Diagnostic::error("expected an item, found `,`", span));
                    self.bump_error();
                    continue;
                }
                K::Dot3 => {
                    self.start(K::Spread);
                    let dots = self.current_range();
                    self.bump();
                    deepest = deepest.max(self.value(dots));
                    self.finish();
                }
                _ => {
                    let depth = self.expression(0);
                    deepest = deepest.max(depth.unwrap_or(0));
                }
            }
            match self.current() {
                K::Comma => self.bump(),
                K::Eof | K::RBracket => break,
                kind if is_closing(kind) => break,
                _ if self.bracket_ends() => break,
                // The line after a dot left without a name starts the next
                // item.
                kind if (starts_expression(kind) || kind == K::Dot3) && self.after_dot_left() => {}
                kind if starts_expression(kind) || kind == K::Dot3 => {
                    let at = self.span(TextRange::empty(TextSize::new(self.offset)));
                    self.report_with(|p| {
                        Diagnostic::error(
                            format!("expected `,` or `]`, found {}", kind.describe()),
                            p.current_span(),
                        )
                        .with_possible_suggestion(
                            "to separate the items, add a `,`",
                            at,
                            ",",
                        )
                    });
                }
                kind => {
                    let span = self.current_span();
                    self.report_with(|_| {
                        Diagnostic::error(
                            format!("expected `,` or `]`, found {}", kind.describe()),
                            span,
                        )
                    });
                    self.bump_error();
                }
            }
        }
        deepest
    }

    /// `[i]` or `[a..b]` after what it indexes, which has been parsed since
    /// `checkpoint`. Returns the index's depth.
    fn index(&mut self, checkpoint: rowan::Checkpoint) -> u32 {
        self.start_at(checkpoint, SyntaxKind::IndexExpr);
        let open = self.current_range();
        self.bump();
        let inner = self.bracketed(SyntaxKind::RBracket, false, |parser| {
            parser.nested(|parser| {
                parser.in_index = true;
                if matches!(parser.current(), SyntaxKind::Dot2 | SyntaxKind::Dot2Eq) {
                    // A range with no start.
                    let checkpoint = parser.builder.checkpoint();
                    return Some(parser.range_end(checkpoint, RANGE_POWER.1) + 1);
                }
                parser.expression(0)
            })
        });
        if self.too_deep {
            self.finish();
            return inner.unwrap_or(0);
        }
        if inner.is_none() && !self.unfinished(SyntaxKind::RBracket) {
            let span = self.current_span();
            let found = self.current().describe();
            self.report_with(|p| {
                Diagnostic::error(format!("expected an index, found {found}"), span)
                    .with_label(p.span(open), "this `[` needs an index after it")
            });
        }
        self.close(open, SyntaxKind::RBracket);
        self.finish();
        inner.unwrap_or(0)
    }

    /// `if c { … }`, with `else { … }` or `else if …` after it if there is
    /// one. Returns its depth.
    fn if_expr(&mut self) -> u32 {
        use SyntaxKind as K;
        self.start(K::IfExpr);
        let keyword = self.current_range();
        self.bump();
        let mut depth = self.condition(keyword);
        depth = depth.max(self.body(keyword));
        // A line that starts with `else` continues the `if` above it.
        if self.current() == K::ElseKw && !self.too_deep {
            let else_keyword = self.current_range();
            self.bump();
            depth = depth.max(match self.current() {
                // Each `else if` nests another `if`.
                K::IfKw => {
                    self.depth += 1;
                    let inner = self.nested(|parser| Some(parser.if_expr())).unwrap_or(0);
                    self.depth -= 1;
                    inner + 1
                }
                _ => self.body(else_keyword),
            });
        }
        self.finish();
        depth + 1
    }

    /// `while c { … }`. Returns its depth.
    fn while_expr(&mut self) -> u32 {
        self.start(SyntaxKind::WhileExpr);
        let keyword = self.current_range();
        self.bump();
        let mut depth = self.condition(keyword);
        depth = depth.max(self.body(keyword));
        self.finish();
        depth + 1
    }

    /// `for x in xs { … }`, with a second name, as in `for i, x`, and a
    /// filter, as in `for x in xs if c`, if there are. Returns its depth.
    fn for_expr(&mut self) -> u32 {
        use SyntaxKind as K;
        self.start(K::ForExpr);
        let keyword = self.current_range();
        self.bump();
        let mut depth = self.pattern();
        if self.current() == K::Comma {
            self.bump();
            depth = depth.max(self.pattern());
        }
        if self.current() == K::InKw {
            let in_keyword = self.current_range();
            self.bump();
            depth = depth.max(self.condition(in_keyword));
        } else if !self.too_deep {
            let span = self.current_span();
            let found = self.current().describe();
            self.report_with(|p| {
                Diagnostic::error(format!("expected `in`, found {found}"), span)
                    .with_label(p.span(keyword), "`for` names what it takes, then `in`")
            });
            // Take what follows as what is iterated, so that it is not
            // reported again.
            if starts_expression(self.current())
                && self.current() != K::LBrace
                && !self.line_break_before()
            {
                depth = depth.max(self.condition(keyword));
            }
        }
        if self.current() == K::IfKw {
            let if_keyword = self.current_range();
            self.bump();
            depth = depth.max(self.condition(if_keyword));
        }
        // A loop takes more of the stack to parse than a level, so its body
        // counts as two.
        self.depth += 1;
        depth = depth.max(self.body(keyword) + 1);
        self.depth -= 1;
        self.finish();
        depth + 1
    }

    /// A pattern, which declares names: a name, for now. Returns its
    /// depth.
    fn pattern(&mut self) -> u32 {
        use SyntaxKind as K;
        match self.current() {
            kind if kind.is_name() => {
                self.start(K::Name);
                self.name_token();
                self.finish();
                1
            }
            K::LBrace => self.object_pattern(),
            K::LBracket => self.list_pattern(),
            _ => {
                let span = self.current_span();
                let found = self.current().describe();
                self.report_with(|_| {
                    Diagnostic::error(format!("expected a name or a pattern, found {found}"), span)
                });
                0
            }
        }
    }

    /// `{ name; version }`: names of fields, separated as statements are.
    /// Returns its depth.
    fn object_pattern(&mut self) -> u32 {
        use SyntaxKind as K;
        let open = self.current_range();
        self.start(K::ObjectPattern);
        self.bump();
        self.bracketed(K::RBrace, true, |parser| {
            while !parser.too_deep {
                match parser.current() {
                    K::Eof | K::RBrace => break,
                    _ if parser.bracket_ends() => break,
                    K::Semicolon => parser.bump(),
                    K::Comma => {
                        let span = parser.current_span();
                        parser.report_with(|_| {
                            Diagnostic::error(
                                "the names in an object pattern are separated by `;`, not `,`",
                                span,
                            )
                            .with_suggestion("use `;`", span, ";")
                        });
                        parser.bump_error();
                    }
                    kind if kind.is_name() => {
                        parser.start(K::Name);
                        parser.name_token();
                        parser.finish();
                        if parser.current() == K::Colon {
                            let span = parser.current_span();
                            parser.report_with(|_| {
                                Diagnostic::error("a field cannot be renamed in a pattern", span)
                                    .with_note("an object pattern names the fields it takes")
                            });
                            parser.skip_rest_of_statement();
                        } else {
                            parser.end_of_statement();
                        }
                    }
                    kind => {
                        let span = parser.current_span();
                        parser.report_with(|_| {
                            Diagnostic::error(
                                format!("expected a field's name, found {}", kind.describe()),
                                span,
                            )
                        });
                        if is_closing(kind) {
                            break;
                        }
                        parser.skip_rest_of_statement();
                    }
                }
            }
        });
        if !self.too_deep {
            self.close(open, K::RBrace);
        }
        self.finish();
        2
    }

    /// `[first, second, ...rest]`. Returns its depth.
    fn list_pattern(&mut self) -> u32 {
        use SyntaxKind as K;
        let open = self.current_range();
        self.start(K::ListPattern);
        self.bump();
        let inner = self.bracketed(K::RBracket, false, |parser| {
            parser.nested(|parser| {
                let mut deepest = 0;
                let mut rest: Option<TextRange> = None;
                while !parser.too_deep {
                    match parser.current() {
                        K::Eof | K::RBracket => break,
                        kind if is_closing(kind) => break,
                        _ if parser.bracket_ends() => break,
                        K::Dot3 => {
                            let dots = parser.current_range();
                            parser.start(K::RestPattern);
                            parser.bump();
                            if parser.current().is_name() {
                                parser.start(K::Name);
                                parser.name_token();
                                parser.finish();
                            } else {
                                let span = parser.current_span();
                                let found = parser.current().describe();
                                parser.report_with(|_| {
                                    Diagnostic::error(
                                        format!("expected a name after `...`, found {found}"),
                                        span,
                                    )
                                });
                            }
                            parser.finish();
                            if let Some(first) = rest {
                                parser.report_with(|p| {
                                    Diagnostic::error(
                                        "a list pattern can only have one `...`",
                                        p.span(dots),
                                    )
                                    .with_label(p.span(first), "the first is here")
                                });
                            }
                            rest = Some(dots);
                        }
                        _ => {
                            let before = parser.tokens.position();
                            if let Some(first) = rest {
                                parser.report_with(|p| {
                                    Diagnostic::error(
                                        "`...` takes the items left, so it must come last",
                                        p.span(first),
                                    )
                                });
                                rest = None;
                            }
                            deepest = deepest.max(parser.pattern());
                            if parser.tokens.position() == before {
                                parser.bump_error();
                            }
                        }
                    }
                    match parser.current() {
                        K::Comma => parser.bump(),
                        K::Eof | K::RBracket => break,
                        kind if is_closing(kind) => break,
                        _ if parser.bracket_ends() => break,
                        _ if parser.after_dot_left() => {}
                        kind => {
                            let span = parser.current_span();
                            parser.report_with(|_| {
                                Diagnostic::error(
                                    format!("expected `,` or `]`, found {}", kind.describe()),
                                    span,
                                )
                            });
                            parser.bump_error();
                        }
                    }
                }
                Some(deepest)
            })
        });
        if !self.too_deep {
            self.close(open, K::RBracket);
        }
        self.finish();
        inner.unwrap_or(0) + 1
    }

    /// `match x { T => … }`. Returns its depth.
    fn match_expr(&mut self) -> u32 {
        use SyntaxKind as K;
        self.start(K::MatchExpr);
        let keyword = self.current_range();
        self.bump();
        let mut depth = self.condition(keyword);
        if !self.too_deep {
            if self.current() == K::LBrace {
                let open = self.current_range();
                self.bump();
                let arms = self.bracketed(K::RBrace, true, |parser| {
                    parser.nested(|parser| Some(parser.match_arms()))
                });
                depth = depth.max(arms.unwrap_or(0) + 1);
                if !self.too_deep {
                    self.close(open, K::RBrace);
                }
            } else {
                self.report_with(|p| {
                    let (span, found) = p.expected_place();
                    Diagnostic::error(format!("expected `{{`{found}"), span)
                        .with_label(p.span(keyword), "`match` needs arms in braces after it")
                });
            }
        }
        self.finish();
        depth + 1
    }

    /// The arms of a `match`, up to its `}`. Returns the depth of the
    /// deepest.
    fn match_arms(&mut self) -> u32 {
        use SyntaxKind as K;
        let mut deepest = 0;
        while !self.too_deep {
            match self.current() {
                K::Eof => break,
                kind if Some(kind) == self.closer => break,
                _ if self.bracket_ends() => break,
                K::Semicolon => {
                    self.bump();
                    continue;
                }
                K::Comma => {
                    let span = self.current_span();
                    self.report_with(|_| {
                        Diagnostic::error("arms are separated by `;`, not `,`", span)
                            .with_suggestion("use `;`", span, ";")
                    });
                    self.bump_error();
                    continue;
                }
                _ => {}
            }
            let before = self.tokens.position();
            self.start(K::MatchArm);
            if self.current() == K::ElseKw {
                self.bump();
            } else {
                self.type_expr(None);
            }
            if self.current() == K::FatArrow {
                let arrow = self.current_range();
                self.check_spacing(arrow);
                self.bump();
                self.skip_trivia();
                let value = self.builder.checkpoint();
                let value_start = TextSize::new(self.offset);
                deepest = deepest.max(self.value(arrow));
                if is_assignment_operator(self.current()) {
                    self.assignment_in_arm(value, value_start);
                }
            } else if self.tokens.position() != before {
                let span = self.current_span();
                let found = self.current().describe();
                self.report_with(|_| {
                    Diagnostic::error(format!("expected `=>`, found {found}"), span)
                });
                self.skip_rest_of_statement();
            }
            self.finish();
            if self.tokens.position() == before {
                // Nothing could start an arm here: skip the token.
                self.bump_error();
            }
            self.end_of_statement();
        }
        deepest
    }

    /// Reports an assignment used as an arm's value, whose target has been
    /// parsed since `checkpoint`, at `start`, and whose operator is next.
    /// The assignment is kept in the tree, so that the checker sees it.
    fn assignment_in_arm(&mut self, checkpoint: rowan::Checkpoint, start: TextSize) {
        let operator = self.current_span();
        self.start_at(checkpoint, SyntaxKind::Assignment);
        self.bump();
        self.value(operator.range);
        self.finish();
        let end = TextSize::new(self.offset);
        self.report_with(|p| {
            Diagnostic::error("an arm's value cannot be an assignment", operator)
                .with_note("an arm's value is an expression; an assignment is a statement")
                .with_edits(
                    "to change a binding, put the assignment in braces",
                    vec![
                        Edit::new(p.span(TextRange::empty(start)), "{ "),
                        Edit::new(p.span(TextRange::empty(end)), " }"),
                    ],
                    Applicability::Certain,
                )
        });
    }

    /// The condition after `keyword`, in which a `{` starts the body.
    /// Returns its depth.
    fn condition(&mut self, keyword: TextRange) -> u32 {
        let outer = std::mem::replace(&mut self.no_block, true);
        self.depth += 1;
        let condition = self.nested(|parser| parser.expression(0));
        self.depth -= 1;
        if condition.is_none() && !self.too_deep {
            self.expected_operand(keyword);
        }
        self.no_block = outer;
        condition.unwrap_or(0)
    }

    /// The block after `keyword`'s condition. Returns its depth.
    fn body(&mut self, keyword: TextRange) -> u32 {
        if self.too_deep {
            return 0;
        }
        if self.current() == SyntaxKind::LBrace {
            return self.block().unwrap_or(0);
        }
        self.report_with(|p| {
            let (span, found) = p.expected_place();
            let symbol = &p.text[keyword];
            Diagnostic::error(format!("expected `{{`{found}"), span).with_label(
                p.span(keyword),
                format!("`{symbol}` needs a block after it"),
            )
        });
        0
    }

    /// A type: a union of one or more members, each perhaps followed by
    /// `?`. Returns its depth. Reports a missing type as wanted after the
    /// token at `after`, if given.
    fn type_expr(&mut self, after: Option<TextRange>) -> u32 {
        self.skip_trivia();
        let checkpoint = self.builder.checkpoint();
        let Some(mut depth) = self.optional_type(after) else {
            return 0;
        };
        if self.current() != SyntaxKind::Pipe || (self.lines_matter && self.line_break_before()) {
            return depth;
        }
        self.start_at(checkpoint, SyntaxKind::UnionType);
        while self.current() == SyntaxKind::Pipe && !self.too_deep {
            let pipe = self.current_range();
            self.check_spacing(pipe);
            self.bump();
            depth = depth.max(self.optional_type(Some(pipe)).unwrap_or(0));
        }
        self.finish();
        depth + 1
    }

    /// A member of a union: a type, perhaps followed by `?`. Returns its
    /// depth, or `None` if there was none.
    fn optional_type(&mut self, after: Option<TextRange>) -> Option<u32> {
        self.skip_trivia();
        let checkpoint = self.builder.checkpoint();
        let mut depth = self.type_atom(after)?;
        while self.current() == SyntaxKind::Question && !self.line_break_before() && !self.too_deep
        {
            self.start_at(checkpoint, SyntaxKind::OptionalType);
            self.bump();
            self.finish();
            depth += 1;
            if self.depth + depth > MAX_NESTING {
                self.refuse_depth();
            }
        }
        Some(depth)
    }

    /// One type that is not a union. Returns its depth, or `None` if there
    /// was none, having reported it.
    fn type_atom(&mut self, after: Option<TextRange>) -> Option<u32> {
        use SyntaxKind as K;
        self.skip_trivia();
        let checkpoint = self.builder.checkpoint();
        let depth = match self.current() {
            K::TypeofKw => {
                self.start(K::TypeofType);
                let keyword = self.current_range();
                self.bump();
                let saved = std::mem::replace(&mut self.no_block, true);
                self.depth += 1;
                let operand = self.nested(|parser| parser.operand());
                self.depth -= 1;
                self.no_block = saved;
                if operand.is_none() && !self.too_deep {
                    self.expected_operand(keyword);
                }
                self.finish();
                operand.unwrap_or(0) + 1
            }
            kind if kind.is_name() => {
                let dotted = self.nth(1) == K::Dot && self.glued(1) && self.glued(2);
                if self.nth(1) == K::ColonColon || dotted {
                    self.path(true);
                } else {
                    self.start(K::NameRef);
                    self.name_token();
                    self.finish();
                }
                if self.current() != K::Lt {
                    return Some(1);
                }
                // `List<T>`.
                self.start_at(checkpoint, K::GenericType);
                let open = self.current_range();
                self.bump();
                let inner = self.bracketed(K::Gt, false, |parser| {
                    parser.nested(|parser| Some(parser.type_list(open)))
                });
                if !self.too_deep {
                    self.close(open, K::Gt);
                }
                self.finish();
                inner.unwrap_or(0) + 1
            }
            K::IntNumber | K::FloatNumber | K::TrueKw | K::FalseKw | K::NoneKw => {
                self.start(K::LiteralType);
                self.literal_token();
                self.finish();
                1
            }
            K::Minus if matches!(self.nth(1), K::IntNumber | K::FloatNumber) => {
                self.start(K::LiteralType);
                self.bump();
                self.literal_token();
                self.finish();
                1
            }
            K::StringTag | K::StringOpen => {
                self.start(K::LiteralType);
                self.string();
                self.finish();
                1
            }
            K::LBracket => {
                let open = self.current_range();
                self.start(K::TupleType);
                self.bump();
                let inner = self.bracketed(K::RBracket, false, |parser| {
                    parser.nested(|parser| Some(parser.type_list(open)))
                });
                if !self.too_deep {
                    self.close(open, K::RBracket);
                }
                self.finish();
                inner.unwrap_or(0) + 1
            }
            K::LBrace if !self.no_block => self.object_type(),
            K::LParen => self.paren_or_callable_type(checkpoint),
            _ => {
                self.report_with(|p| {
                    let (span, found) = p.expected_place();
                    let mut diagnostic = Diagnostic::error(format!("expected a type{found}"), span);
                    if let Some(after) = after {
                        let symbol = &p.text[after];
                        diagnostic = diagnostic
                            .with_label(p.span(after), format!("`{symbol}` needs a type after it"));
                    }
                    if p.no_block && p.current() == K::LBrace {
                        diagnostic = diagnostic
                            .with_note("a `{` after a condition starts the body")
                            .with_help(
                                "to test against an object type, put the test in parentheses",
                            );
                    }
                    diagnostic
                });
                return None;
            }
        };
        if self.depth + depth > MAX_NESTING {
            self.refuse_depth();
        }
        Some(depth)
    }

    /// Types separated by `,`, up to the bracket that closes the one at
    /// `open`, in a [`SyntaxKind::TypeList`]. Returns the depth of the
    /// deepest.
    fn type_list(&mut self, open: TextRange) -> u32 {
        use SyntaxKind as K;
        self.start(K::TypeList);
        let mut deepest = 0;
        while !self.too_deep {
            match self.current() {
                K::Eof => break,
                kind if Some(kind) == self.closer || is_closing(kind) => break,
                _ if self.bracket_ends() => break,
                _ => {}
            }
            let before = self.tokens.position();
            // `escaping` is a word only here, before a type in
            // parentheses, which can be a callable type's parameters.
            if &self.text[open] == "("
                && self.current() == K::Ident
                && self.current_text() == "escaping"
                && (self.nth(1) == K::LParen || self.nth(1).is_name())
            {
                self.start(K::EscapingType);
                self.bump();
                deepest = deepest.max(self.type_expr(Some(open)) + 1);
                self.finish();
            } else {
                deepest = deepest.max(self.type_expr(Some(open)));
            }
            if self.tokens.position() == before {
                // Nothing could start a type: skip the token.
                self.bump_error();
            }
            match self.current() {
                K::Comma => self.bump(),
                K::Eof => break,
                kind if Some(kind) == self.closer || is_closing(kind) => break,
                _ if self.bracket_ends() => break,
                _ if self.after_dot_left() => {}
                kind => {
                    let span = self.current_span();
                    let closer = self.closer.map_or("`)`", SyntaxKind::describe);
                    self.report_with(|_| {
                        Diagnostic::error(
                            format!("expected `,` or {closer}, found {}", kind.describe()),
                            span,
                        )
                    });
                    self.bump_error();
                }
            }
        }
        self.finish();
        deepest
    }

    /// `{ width: Int; height: Int }`: fields with their types, separated as
    /// statements are. Returns its depth.
    fn object_type(&mut self) -> u32 {
        use SyntaxKind as K;
        let open = self.current_range();
        self.start(K::ObjectType);
        self.bump();
        let inner = self.bracketed(K::RBrace, true, |parser| {
            parser.nested(|parser| {
                let mut deepest = 0;
                while !parser.too_deep {
                    match parser.current() {
                        K::Eof | K::RBrace => break,
                        _ if parser.bracket_ends() => break,
                        K::Semicolon => parser.bump(),
                        K::LBracket => {
                            deepest = deepest.max(parser.object_type_rest());
                            parser.end_of_statement();
                        }
                        K::Dot3 => {
                            parser.start(K::ObjectTypeSpread);
                            let dots = parser.current_range();
                            parser.bump();
                            deepest = deepest.max(parser.type_expr(Some(dots)));
                            parser.finish();
                            parser.end_of_statement();
                        }
                        K::Comma => {
                            let span = parser.current_span();
                            parser.report_with(|_| {
                                Diagnostic::error(
                                    "the fields of an object type are separated by `;`, not `,`",
                                    span,
                                )
                                .with_suggestion("use `;`", span, ";")
                            });
                            parser.bump_error();
                        }
                        kind if kind.is_name() => {
                            parser.start(K::ObjectTypeField);
                            parser.start(K::Name);
                            parser.name_token();
                            parser.finish();
                            // `port?: Int`: a field that may be absent.
                            if parser.current() == K::Question {
                                parser.bump();
                            }
                            if parser.current() == K::Colon {
                                let colon = parser.current_range();
                                parser.bump();
                                deepest = deepest.max(parser.type_expr(Some(colon)));
                            } else {
                                let span = parser.current_span();
                                let found = parser.current().describe();
                                parser.report_with(|_| {
                                    Diagnostic::error(format!("expected `:`, found {found}"), span)
                                        .with_note(
                                            "each field of an object type is written `name: Type`",
                                        )
                                });
                            }
                            parser.finish();
                            parser.end_of_statement();
                        }
                        kind => {
                            let span = parser.current_span();
                            parser.report_with(|_| {
                                Diagnostic::error(
                                    format!("expected a field's name, found {}", kind.describe()),
                                    span,
                                )
                            });
                            if is_closing(kind) {
                                break;
                            }
                            parser.skip_rest_of_statement();
                        }
                    }
                }
                Some(deepest)
            })
        });
        if !self.too_deep {
            self.close(open, K::RBrace);
        }
        self.finish();
        inner.unwrap_or(0) + 1
    }

    /// `[K]: V` in an object type: the type of every other field whose key
    /// is a `K`. Returns its depth.
    fn object_type_rest(&mut self) -> u32 {
        use SyntaxKind as K;
        self.start(K::ObjectTypeRest);
        let open = self.current_range();
        self.bump();
        let key = self.bracketed(K::RBracket, false, |parser| {
            parser.nested(|parser| Some(parser.type_expr(Some(open))))
        });
        let mut depth = key.unwrap_or(0);
        if !self.too_deep {
            self.close(open, K::RBracket);
            // `[80]?: String`: fields with those keys, each of which may be
            // absent.
            if self.current() == K::Question {
                self.bump();
            }
            if self.current() == K::Colon {
                let colon = self.current_range();
                self.bump();
                depth = depth.max(self.type_expr(Some(colon)));
            } else {
                let span = self.current_span();
                let found = self.current().describe();
                self.report_with(|_| {
                    Diagnostic::error(format!("expected `:`, found {found}"), span).with_note(
                        "a type for other fields is written `[Key]: Type`, as in `[String]: Int`",
                    )
                });
            }
        }
        self.finish();
        depth + 1
    }

    /// `(T)`, a type in parentheses, or a callable type: `(A, B): R` or
    /// `(A, B) -> R`. The two are told apart by what follows the `)`.
    /// Returns the depth.
    fn paren_or_callable_type(&mut self, checkpoint: rowan::Checkpoint) -> u32 {
        use SyntaxKind as K;
        let open = self.current_range();
        self.start(K::ParenType);
        self.bump();
        let inner = self.bracketed(K::RParen, false, |parser| {
            parser.nested(|parser| Some(parser.type_list(open)))
        });
        if self.too_deep {
            self.finish();
            return inner.unwrap_or(0) + 1;
        }
        self.close(open, K::RParen);
        self.finish();
        let mut depth = inner.unwrap_or(0) + 1;
        if matches!(self.current(), K::Colon | K::Arrow) {
            // The parentheses hold the parameters' types.
            self.start_at(checkpoint, K::CallableType);
            let marker = self.current_range();
            if self.current() == K::Arrow {
                self.check_spacing(marker);
            }
            self.bump();
            self.depth += 1;
            let result = self.nested(|parser| Some(parser.type_expr(Some(marker))));
            self.depth -= 1;
            depth = depth.max(result.unwrap_or(0)).max(self.throws_clause()) + 1;
            self.finish();
        }
        depth
    }

    /// Adds a literal token, reporting a malformed number.
    fn literal_token(&mut self) {
        if matches!(
            self.current(),
            SyntaxKind::IntNumber | SyntaxKind::FloatNumber
        ) {
            self.check_number();
        }
        self.bump();
    }

    /// Runs `parse` inside a bracket closed by `closer`, in which line
    /// breaks matter or not.
    fn bracketed<T>(
        &mut self,
        closer: SyntaxKind,
        lines_matter: bool,
        parse: impl FnOnce(&mut Self) -> T,
    ) -> T {
        let outer = (
            self.closer,
            self.unclosed_indent,
            self.lines_matter,
            self.no_block,
            self.in_index,
        );
        let slot = closer_slot(closer).expect("a bracket's closer");
        // The bracket's token is the one just taken.
        let opened = self.offset - self.tokens[self.tokens.position() - 1].len;
        self.unclosed_indent = self.brackets.unclosed_at(opened);
        self.closer = Some(closer);
        self.lines_matter = lines_matter;
        self.no_block = false;
        self.in_index = false;
        self.depth += 1;
        self.open[slot] += 1;
        let result = parse(self);
        self.open[slot] -= 1;
        self.depth -= 1;
        (
            self.closer,
            self.unclosed_indent,
            self.lines_matter,
            self.no_block,
            self.in_index,
        ) = outer;
        result
    }

    /// Whether the next token closes a bracket that encloses the innermost
    /// one, which `closer` closes, if any: then the innermost is left
    /// unclosed, and the token is left for the bracket it closes. `>` is
    /// an operator too, so it ends nothing it does not close.
    fn closes_enclosing(&self, closer: Option<SyntaxKind>) -> bool {
        let kind = self.current();
        is_closing(kind)
            && Some(kind) != closer
            && closer_slot(kind).is_some_and(|slot| self.open[slot] > 0)
    }

    /// Whether the next token ends the innermost open bracket, though it
    /// does not close it.
    fn bracket_ends(&self) -> bool {
        self.closer
            .is_some_and(|closer| self.ends(closer, self.unclosed_indent))
    }

    /// Whether the next token ends the open bracket that `closer` closes,
    /// though it does not close it; `unclosed` is the indentation of the
    /// bracket's line if nothing closes it. See the module's documentation.
    fn ends(&self, closer: SyntaxKind, unclosed: Option<u32>) -> bool {
        use SyntaxKind as K;
        let kind = self.current();
        if kind == closer {
            return false;
        }
        if self.closes_enclosing(Some(closer)) {
            return true;
        }
        // An interpolation the lexer closes is followed by its string's
        // text: only its own closer ends it.
        if closer == K::InterpClose && unclosed.is_none() {
            return false;
        }
        let declaration =
            closer != K::RBrace && matches!(kind, K::FnKw | K::LetKw | K::MutKw | K::Ident);
        if !(declaration || unclosed.is_some()) || !self.line_break_before() {
            return false;
        }
        (declaration && self.declaration_follows())
            || unclosed.is_some_and(|indent| self.line_indent() <= indent)
    }

    /// Whether the next token starts its line and a declaration there.
    fn declaration_starts_line(&self) -> bool {
        // The line break first: it is remembered, and most names are not
        // at the start of a line.
        self.line_break_before() && self.declaration_follows()
    }

    /// Whether the next token starts a declaration, or a statement that
    /// cannot be part of an expression: `fn`, `let`, `mut`, `static fn`,
    /// `extern fn`, and `type`, `extern type`, `impl`, `import` or `export`
    /// starting one.
    fn declaration_follows(&self) -> bool {
        use SyntaxKind as K;
        match self.current() {
            K::FnKw => self.nth(1) != K::At,
            K::LetKw | K::MutKw => true,
            K::Ident => match self.current_text() {
                "static" => self.nth(1) == K::FnKw,
                "extern" => self.extern_at(0).is_some(),
                "import" | "export" => self.import_follows(),
                "impl" | "default" => self.impl_follows(),
                "type" => self.type_decl_follows(0),
                "defkind" => self.defkind_at(0),
                "property" => self.property_at(0) || self.kinded_def_at(0),
                _ => self.kinded_def_at(0),
            },
            K::QuotedIdent => self.kinded_def_at(0),
            K::Pound => true,
            _ => false,
        }
    }

    /// The indentation of the next token, which starts its line: how many
    /// characters of space are before it on its line, a tab counting one,
    /// as a space does.
    fn line_indent(&self) -> u32 {
        let start = u32::from(self.current_range().start());
        if let Some((at, indent)) = self.indent_read.get()
            && at == start
        {
            return indent;
        }
        let indent = self.text[..start as usize]
            .chars()
            .rev()
            .take_while(|&c| c.is_whitespace() && c != '\n' && c != '\r')
            .count();
        let indent = u32::try_from(indent).expect("fewer characters than bytes");
        self.indent_read.set(Some((start, indent)));
        indent
    }

    /// Adds tokens to the open node up to and including the one at
    /// `index`.
    fn bump_through(&mut self, index: usize) {
        while self.tokens.position() <= index {
            self.bump_any();
        }
    }

    /// Adds the next token, after trivia, to the open node, and if it
    /// opens a bracket that is closed, everything to its closer.
    fn bump_bracketed(&mut self) {
        self.skip_trivia();
        match self.brackets.closer_of(self.tokens.position()) {
            Some(close) => self.bump_through(close),
            None => self.bump_any(),
        }
    }

    /// `(expression)`, or `(expression: Type)`, which gives the expression
    /// a type it fits.
    fn parenthesized(&mut self) -> Option<u32> {
        let open = self.current_range();
        self.skip_trivia();
        let checkpoint = self.builder.checkpoint();
        self.bump();
        let mut ascribed = false;
        let inner = self.bracketed(SyntaxKind::RParen, false, |parser| {
            parser.nested(|parser| {
                let inner = parser.expression(0);
                if inner.is_some() && parser.current() == SyntaxKind::Colon {
                    ascribed = true;
                    let colon = parser.current_range();
                    parser.bump();
                    let ty = parser.type_expr(Some(colon));
                    return inner.map(|inner| inner.max(ty));
                }
                inner
            })
        });
        let kind = if ascribed {
            SyntaxKind::AscribeExpr
        } else {
            SyntaxKind::ParenExpr
        };
        self.start_at(checkpoint, kind);

        if self.too_deep {
            self.finish();
            return Some(inner.unwrap_or(0) + 1);
        }
        if inner.is_none() && !self.unfinished(SyntaxKind::RParen) {
            let span = self.current_span();
            let found = self.current().describe();
            self.report_with(|_| {
                Diagnostic::error(format!("expected an expression, found {found}"), span)
            });
        }
        self.close(open, SyntaxKind::RParen);
        self.finish();
        Some(inner.unwrap_or(0) + 1)
    }

    /// `{ … }`: statements in braces.
    fn block(&mut self) -> Option<u32> {
        let open = self.current_range();
        self.start(SyntaxKind::BlockExpr);
        self.bump();
        let inner = self.bracketed(SyntaxKind::RBrace, true, |parser| {
            parser.nested(|parser| Some(parser.statements()))
        });
        if !self.too_deep {
            self.close(open, SyntaxKind::RBrace);
        }
        self.finish();
        Some(inner.unwrap_or(0) + 1)
    }

    /// Takes `closer`, which closes the bracket at `open`, reporting and
    /// skipping anything before it.
    fn close(&mut self, open: TextRange, closer: SyntaxKind) {
        let kind = self.current();
        if kind == closer {
            self.bump();
            return;
        }
        let unclosed = self.brackets.unclosed_at(open.start().into());
        let ended = kind == SyntaxKind::Eof || self.ends(closer, unclosed);
        // A dot left without a name at the end of its line has been
        // reported, and the line after it is skipped to the closer.
        if ended || !self.after_dot_left() {
            self.report_with(|p| {
                let (span, found) = p.expected_place();
                let found = if kind == SyntaxKind::Eof { "" } else { &found };
                Diagnostic::error(format!("expected {}{found}", closer.describe()), span)
                    .with_label(p.span(open), "to close this")
            });
        }
        if ended {
            return;
        }

        // Skip to the bracket that closes this one, passing over others,
        // unless what this one is in ends first.
        self.start(SyntaxKind::Error);
        loop {
            match self.current() {
                SyntaxKind::Eof => break,
                kind if kind == closer => break,
                _ if self.ends(closer, unclosed) => break,
                _ => self.bump_bracketed(),
            }
        }
        self.finish();
        if self.current() == closer {
            self.bump();
        }
    }
}
