//! Building a syntax tree from tokens.
//!
//! The parser always produces a tree that holds every token of the input,
//! whatever errors it finds. It reports each error once, wraps text it
//! cannot make sense of in [`SyntaxKind::Error`] nodes, and carries on, so
//! that later stages and tools see as much of the program as possible.
//!
//! Expressions are parsed by precedence climbing. From loosest to tightest:
//!
//! | Operators                      | Grouping                          |
//! |--------------------------------|-----------------------------------|
//! | `or`                           | left                              |
//! | `and`                          | left                              |
//! | `not`                          |                                   |
//! | `==` `!=` `<` `<=` `>` `>=`    | chains of one direction           |
//! | `+` `-`                        | left                              |
//! | `*` `/` `//` `%`               | left                              |
//! | unary `-`                      |                                   |
//! | `**`                           | right                             |
//!
//! `**` binds tighter than a unary `-` on its left, so `-2 ** 2` is
//! `-(2 ** 2)`, and its right operand may itself be negated: `2 ** -1`.
//! `not` binds looser than comparisons, so `not a == b` is `not (a == b)`.
//!
//! Comparisons form one node, however many there are: `0 <= i < n` is a
//! chain of two. Only orderings pointing one way chain; see
//! [`CompareOp::chains_with`].

use gcsl2_diagnostics::{Diagnostic, FileId, Span};
use rowan::{GreenNode, GreenNodeBuilder, TextRange, TextSize};

use crate::SyntaxKind;
use crate::ast::CompareOp;
use crate::lexer::Token;
use crate::literal::parse_number;

/// How deeply expressions may nest: parentheses, operators and their
/// operands all count. Deeper input is refused with a diagnostic, which
/// bounds the recursion of every stage that walks a tree.
pub const MAX_NESTING: u32 = 512;

pub(crate) fn parse(file: FileId, text: &str, tokens: &[Token]) -> (GreenNode, Vec<Diagnostic>) {
    let mut parser = Parser {
        file,
        text,
        tokens,
        index: 0,
        offset: 0,
        builder: GreenNodeBuilder::new(),
        diagnostics: Vec::new(),
        depth: 0,
        open_parens: 0,
        too_deep: false,
    };
    parser.root();
    (parser.builder.finish(), parser.diagnostics)
}

struct Parser<'t> {
    file: FileId,
    text: &'t str,
    tokens: &'t [Token],
    /// The next token to add to the tree.
    index: usize,
    /// Where that token starts.
    offset: u32,
    builder: GreenNodeBuilder<'static>,
    diagnostics: Vec<Diagnostic>,
    /// How many expressions enclose the one being parsed.
    depth: u32,
    /// How many `(` are open around the expression being parsed.
    open_parens: u32,
    /// Whether the input has been found to nest too deeply, after which
    /// the parser stops and takes the rest of the input as an error.
    too_deep: bool,
}

/// An infix operator's binding power on each side.
fn infix_power(kind: SyntaxKind) -> Option<(u8, u8)> {
    use SyntaxKind as K;
    Some(match kind {
        K::OrKw => (1, 2),
        K::AndKw => (3, 4),
        _ if is_comparison(kind) => COMPARISON_POWER,
        K::Plus | K::Minus => (9, 10),
        K::Star | K::Slash | K::Slash2 | K::Percent => (11, 12),
        K::Star2 => (15, 14),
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

/// How tightly a unary `-` binds its operand: looser than `**`.
const NEGATION_POWER: u8 = 13;

fn is_comparison(kind: SyntaxKind) -> bool {
    CompareOp::from_kind(kind).is_some()
}

fn starts_expression(kind: SyntaxKind) -> bool {
    use SyntaxKind as K;
    matches!(
        kind,
        K::IntNumber | K::FloatNumber | K::TrueKw | K::FalseKw | K::LParen | K::Minus | K::NotKw
    )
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
        while self.index < self.tokens.len() && self.tokens[self.index].kind.is_trivia() {
            self.bump_any();
        }
    }

    /// The index and offset of the next token that is not trivia.
    fn next_significant(&self) -> (usize, u32) {
        let mut index = self.index;
        let mut offset = self.offset;
        while index < self.tokens.len() && self.tokens[index].kind.is_trivia() {
            offset += self.tokens[index].len;
            index += 1;
        }
        (index, offset)
    }

    /// The next token's kind, after trivia.
    fn current(&self) -> SyntaxKind {
        let (index, _) = self.next_significant();
        self.tokens
            .get(index)
            .map_or(SyntaxKind::Eof, |token| token.kind)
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

    /// Adds the next token, trivia or not, to the open node.
    fn bump_any(&mut self) {
        let token = self.tokens[self.index];
        let start = self.offset as usize;
        let end = start + token.len as usize;
        self.builder
            .token(rowan::SyntaxKind(token.kind as u16), &self.text[start..end]);
        self.index += 1;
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

    fn finish(&mut self) {
        self.builder.finish_node();
    }

    // Diagnostics.

    fn span(&self, range: TextRange) -> Span {
        Span::new(self.file, range)
    }

    fn current_span(&self) -> Span {
        let range = self.current_range();
        self.span(range)
    }

    fn report(&mut self, diagnostic: Diagnostic) {
        self.diagnostics.push(diagnostic);
    }

    /// Reports that the input nests too deeply, once, and stops the parser.
    fn refuse_depth(&mut self) {
        if !self.too_deep {
            self.too_deep = true;
            let span = self.current_span();
            self.report(
                Diagnostic::error("this expression is nested too deeply", span)
                    .with_primary_label(format!("nesting passes {MAX_NESTING} levels here"))
                    .with_help("split the expression into smaller parts"),
            );
        }
    }

    // Grammar.

    fn root(&mut self) {
        // Not `start`, which would add leading trivia before the root.
        self.builder
            .start_node(rowan::SyntaxKind(SyntaxKind::Root as u16));
        if self.current() == SyntaxKind::Eof {
            let span = self.current_span();
            self.report(Diagnostic::error("expected an expression", span));
        } else {
            self.expression(0);
        }

        if !self.too_deep && self.current() != SyntaxKind::Eof {
            let kind = self.current();
            let span = self.current_span();
            let mut diagnostic = Diagnostic::error(
                format!(
                    "expected an operator or the end of the input, found {}",
                    kind.describe()
                ),
                span,
            );
            if kind == SyntaxKind::Eq {
                diagnostic = diagnostic.with_help("compare with `==`");
            }
            self.report(diagnostic);
        }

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

    /// An expression whose operators bind at least as tightly as
    /// `min_power`. Returns the depth of the tree it built, or `None` if it
    /// found no expression.
    fn expression(&mut self, min_power: u8) -> Option<u32> {
        self.skip_trivia();
        let checkpoint = self.builder.checkpoint();
        let mut depth = self.operand()?;

        loop {
            if self.too_deep {
                return Some(depth);
            }
            let kind = self.current();
            let Some((left_power, right_power)) = infix_power(kind) else {
                break;
            };
            if left_power < min_power {
                break;
            }

            depth = if is_comparison(kind) {
                self.comparison(checkpoint, depth)
            } else {
                self.start_at(checkpoint, SyntaxKind::BinaryExpr);
                let right = self.operator_and_operand(right_power);
                self.finish();
                depth.max(right) + 1
            };
            if self.depth + depth > MAX_NESTING {
                self.refuse_depth();
            }
        }
        Some(depth)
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
                self.report(bad_chain(
                    (before, self.span(before_range)),
                    (op, self.span(operator)),
                ));
            }
            previous = Some((op, operator));
            deepest = deepest.max(self.operator_and_operand(COMPARISON_POWER.1));
        }
        self.finish();
        deepest + 1
    }

    /// Reports the binary operator at `operator` if it lacks a space on
    /// either side, with a fix that adds them.
    ///
    /// Names can contain `-` and `+`, so `a-b` is a name; requiring spaces
    /// around every binary operator, not only those, means nothing written
    /// without them ever quietly parses as something else.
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
        self.report(
            Diagnostic::error(format!("`{symbol}` needs a space on each side"), span)
                .with_note("names can contain `-` and `+`, so spaces tell an operator apart")
                .with_suggestion("add the spaces", span, replacement),
        );
    }

    /// Runs `parse` one level deeper, unless that is too deep.
    fn nested(&mut self, parse: impl FnOnce(&mut Self) -> Option<u32>) -> Option<u32> {
        if self.depth > MAX_NESTING {
            self.refuse_depth();
            return None;
        }
        parse(self)
    }

    /// Reports that the operator at `operator` has no right operand.
    fn expected_operand(&mut self, operator: TextRange) {
        let span = self.current_span();
        let found = self.current().describe();
        self.report(
            Diagnostic::error(format!("expected an expression, found {found}"), span)
                .with_label(self.span(operator), "this operator needs an operand"),
        );
    }

    /// A literal, parenthesized or negated expression. Skips, and reports,
    /// tokens that cannot start one. Returns `None`, having reported
    /// nothing, if the input ends or the parentheses close first.
    fn operand(&mut self) -> Option<u32> {
        use SyntaxKind as K;
        match self.current() {
            K::IntNumber | K::FloatNumber => {
                self.number();
                Some(1)
            }
            K::TrueKw | K::FalseKw => {
                self.start(K::Literal);
                self.bump();
                self.finish();
                Some(1)
            }
            K::LParen => self.parenthesized(),
            K::Minus => Some(self.prefix(NEGATION_POWER)),
            K::NotKw => Some(self.prefix(NOT_POWER)),
            K::Eof => None,
            K::RParen if self.open_parens > 0 => None,
            _ => self.skip_to_operand(),
        }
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
            self.report(Diagnostic::error(
                format!("expected an expression after {symbol}, found {found}"),
                span,
            ));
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
        self.report(Diagnostic::error(message, self.span(range)));

        self.start(SyntaxKind::Error);
        loop {
            self.bump();
            let next = self.current();
            let closes = next == SyntaxKind::RParen && self.open_parens > 0;
            if next == SyntaxKind::Eof || closes || starts_expression(next) {
                break;
            }
        }
        self.finish();

        // Having reported the error, the error node stands for the operand,
        // so that callers do not report it missing as well.
        if starts_expression(self.current()) {
            self.operand()
        } else {
            Some(0)
        }
    }

    fn number(&mut self) {
        let range = self.current_range();
        if let Err(error) = parse_number(self.current_text()) {
            let at = error.range + range.start();
            let mut diagnostic = Diagnostic::error(error.message, self.span(at));
            if at != range {
                diagnostic = diagnostic.with_label(self.span(range), "in this number");
            }
            if let Some(help) = error.help {
                diagnostic = diagnostic.with_help(help);
            }
            self.report(diagnostic);
        }
        self.start(SyntaxKind::Literal);
        self.bump();
        self.finish();
    }

    fn parenthesized(&mut self) -> Option<u32> {
        let open = self.current_range();
        self.start(SyntaxKind::ParenExpr);
        self.bump();
        self.open_parens += 1;
        self.depth += 1;
        let inner = self.nested(|parser| parser.expression(0));
        self.depth -= 1;
        self.open_parens -= 1;

        if self.too_deep {
            self.finish();
            return Some(inner.unwrap_or(0) + 1);
        }
        if inner.is_none() {
            let span = self.current_span();
            let found = self.current().describe();
            self.report(Diagnostic::error(
                format!("expected an expression, found {found}"),
                span,
            ));
        }

        match self.current() {
            SyntaxKind::RParen => self.bump(),
            kind => {
                let span = self.current_span();
                let message = if kind == SyntaxKind::Eof {
                    "expected `)`".to_owned()
                } else {
                    format!("expected `)`, found {}", kind.describe())
                };
                self.report(
                    Diagnostic::error(message, span).with_label(self.span(open), "to close this"),
                );
                self.skip_to_close();
            }
        }
        self.finish();
        Some(inner.unwrap_or(0) + 1)
    }

    /// Skips to the `)` that closes the current parentheses, and takes it.
    fn skip_to_close(&mut self) {
        if self.current() == SyntaxKind::Eof {
            return;
        }
        self.start(SyntaxKind::Error);
        let mut nesting = 0u32;
        loop {
            match self.current() {
                SyntaxKind::Eof => break,
                SyntaxKind::RParen if nesting == 0 => break,
                SyntaxKind::RParen => nesting -= 1,
                SyntaxKind::LParen => nesting += 1,
                _ => {}
            }
            self.bump();
        }
        self.finish();
        if self.current() == SyntaxKind::RParen {
            self.bump();
        }
    }
}
