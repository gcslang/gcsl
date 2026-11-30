//! GCSL 2's type checker.
//!
//! [`check`] gives every expression of a syntax tree a type, reports the
//! expressions whose operands do not fit their operators, and lowers the
//! tree to an [`ir::Program`] in which every operation is resolved to the
//! types it works on. A program is only produced when there are no errors,
//! so the runtime can rely on it.
//!
//! An expression that is already wrong, because of a syntax error or an
//! error in its operands, has the type [`Ty::Error`]. Operators accept it
//! silently, so one mistake is reported once, not again by everything
//! around it.
//!
//! [`ir::Program`]: gcsl2_runtime::ir::Program

use std::fmt;

use gcsl2_diagnostics::{Diagnostic, FileId, Span};
use gcsl2_runtime::ir::{
    ArithOp, CmpKind, CmpOp, NodeId, NodeKind, NumKind, Program, ProgramBuilder,
};
use gcsl2_runtime::{ArithError, Float, Int, MAX_INT_BITS, Value};
use gcsl2_syntax::ast::{BinaryExpr, BinaryOp, Expr, Literal, PrefixExpr, PrefixOp, Root};
use gcsl2_syntax::literal::{Number, parse_number};
use gcsl2_syntax::{SyntaxKind, SyntaxNode};

/// A type.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Ty {
    /// Integers.
    Int,
    /// Floats.
    Float,
    /// `true` and `false`.
    Bool,
    /// The type of an expression that is already wrong.
    Error,
}

impl Ty {
    fn num_kind(self) -> Option<NumKind> {
        match self {
            Ty::Int => Some(NumKind::Int),
            Ty::Float => Some(NumKind::Float),
            Ty::Bool | Ty::Error => None,
        }
    }

    /// The type with an article, as diagnostics mention it.
    fn with_article(self) -> &'static str {
        match self {
            Ty::Int => "an `Int`",
            Ty::Float => "a `Float`",
            Ty::Bool => "a `Bool`",
            Ty::Error => "an error",
        }
    }
}

impl fmt::Display for Ty {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Ty::Int => "Int",
            Ty::Float => "Float",
            Ty::Bool => "Bool",
            Ty::Error => "{error}",
        })
    }
}

/// The result of checking.
#[derive(Debug)]
pub struct Checked {
    /// The program, if there were no errors.
    pub program: Option<Program>,
    /// The type of the program's value.
    pub ty: Ty,
    /// The problems found.
    pub diagnostics: Vec<Diagnostic>,
}

/// Checks `root`, parsed from `file`, and lowers it to a program.
///
/// The tree may hold syntax errors; they are assumed to have been reported
/// already, and only produce [`Ty::Error`] here.
pub fn check(file: FileId, root: &Root) -> Checked {
    let mut checker = Checker {
        file,
        builder: ProgramBuilder::new(),
        diagnostics: Vec::new(),
    };
    let typed = match root.expr() {
        Some(expr) => checker.expr(&expr),
        None => Typed::ERROR,
    };
    let has_errors = checker.diagnostics.iter().any(Diagnostic::is_error);
    let program = match typed.node {
        Some(node) if !has_errors => Some(checker.builder.finish(node)),
        _ => None,
    };
    Checked {
        program,
        ty: typed.ty,
        diagnostics: checker.diagnostics,
    }
}

/// A checked expression: its type and, unless it is wrong, its node.
#[derive(Clone, Copy)]
struct Typed {
    node: Option<NodeId>,
    ty: Ty,
}

impl Typed {
    const ERROR: Typed = Typed {
        node: None,
        ty: Ty::Error,
    };

    fn new(node: NodeId, ty: Ty) -> Self {
        Self {
            node: Some(node),
            ty,
        }
    }
}

struct Checker {
    file: FileId,
    builder: ProgramBuilder,
    diagnostics: Vec<Diagnostic>,
}

impl Checker {
    fn span(&self, node: &SyntaxNode) -> Span {
        Span::new(self.file, node.text_range())
    }

    fn add(&mut self, kind: NodeKind, span: Span) -> NodeId {
        self.builder.add(kind, span)
    }

    /// Checks `expr`. The parser bounds how deeply expressions nest, which
    /// bounds this recursion.
    fn expr(&mut self, expr: &Expr) -> Typed {
        match expr {
            Expr::Literal(literal) => self.literal(literal),
            Expr::Paren(paren) => paren.expr().map_or(Typed::ERROR, |inner| self.expr(&inner)),
            Expr::Prefix(prefix) => self.prefix(prefix),
            Expr::Binary(binary) => self.binary(binary),
        }
    }

    fn literal(&mut self, literal: &Literal) -> Typed {
        let token = literal.token();
        let span = Span::new(self.file, token.text_range());
        let (value, ty) = match token.kind() {
            SyntaxKind::TrueKw => (Value::Bool(true), Ty::Bool),
            SyntaxKind::FalseKw => (Value::Bool(false), Ty::Bool),
            SyntaxKind::IntNumber | SyntaxKind::FloatNumber => {
                // A malformed number has been reported by the parser.
                let Ok(number) = parse_number(token.text()) else {
                    return Typed::ERROR;
                };
                match self.number(number, span) {
                    Some(typed) => typed,
                    None => return Typed::ERROR,
                }
            }
            kind => unreachable!("the parser makes no {kind:?} literal"),
        };
        Typed::new(self.add(NodeKind::Const(value), span), ty)
    }

    fn number(&mut self, number: Number, span: Span) -> Option<(Value, Ty)> {
        match number {
            Number::Int { radix, digits } => match Int::from_digits(&digits, radix) {
                Ok(value) => Some((Value::Int(value), Ty::Int)),
                Err(ArithError::IntTooLarge) => {
                    self.diagnostics.push(
                        Diagnostic::error("this integer is too large", span)
                            .with_primary_label(format!("it has more than {MAX_INT_BITS} bits")),
                    );
                    None
                }
                Err(error) => unreachable!("reading digits cannot fail with {error:?}"),
            },
            Number::Float(text) => {
                let value: f64 = text.parse().expect("the literal was checked");
                if let Some(value) = Float::new(value) {
                    Some((Value::Float(value), Ty::Float))
                } else {
                    self.diagnostics.push(
                        Diagnostic::error("this float is too large", span)
                            .with_primary_label("the largest float is about `1.8e308`"),
                    );
                    None
                }
            }
        }
    }

    fn prefix(&mut self, prefix: &PrefixExpr) -> Typed {
        let (Some((PrefixOp::Neg, _)), Some(operand)) = (prefix.op(), prefix.operand()) else {
            return Typed::ERROR;
        };
        let typed = self.expr(&operand);
        let Some(node) = typed.node else {
            return Typed::ERROR;
        };
        let span = self.span(prefix.syntax());
        match typed.ty.num_kind() {
            Some(kind) => Typed::new(self.add(NodeKind::Neg(kind, node), span), typed.ty),
            None => {
                let operand_span = self.span(operand.syntax());
                self.diagnostics.push(
                    Diagnostic::error(
                        format!("`-` works on numbers, not `{}`", typed.ty),
                        operand_span,
                    )
                    .with_primary_label(format!("this is {}", typed.ty.with_article())),
                );
                Typed::ERROR
            }
        }
    }

    fn binary(&mut self, binary: &BinaryExpr) -> Typed {
        let (Some((op, _)), Some(lhs), Some(rhs)) = (binary.op(), binary.lhs(), binary.rhs())
        else {
            // Check what is there, for its own errors.
            for operand in [binary.lhs(), binary.rhs()].into_iter().flatten() {
                self.expr(&operand);
            }
            return Typed::ERROR;
        };
        let left = self.expr(&lhs);
        let right = self.expr(&rhs);
        // A chained comparison has been reported by the parser; comparing a
        // comparison's `Bool` would report it again as a type error.
        if is_comparison(op)
            && matches!(&lhs, Expr::Binary(inner) if inner.op().is_some_and(|(op, _)| is_comparison(op)))
        {
            return Typed::ERROR;
        }
        let (Some(left_node), Some(right_node)) = (left.node, right.node) else {
            return Typed::ERROR;
        };
        let operands = Operands {
            left: Operand {
                node: left_node,
                ty: left.ty,
                span: self.span(lhs.syntax()),
            },
            right: Operand {
                node: right_node,
                ty: right.ty,
                span: self.span(rhs.syntax()),
            },
        };
        let span = self.span(binary.syntax());

        let result = match op {
            BinaryOp::Add => self.arith(ArithOp::Add, &operands, span),
            BinaryOp::Sub => self.arith(ArithOp::Sub, &operands, span),
            BinaryOp::Mul => self.arith(ArithOp::Mul, &operands, span),
            BinaryOp::Div => self.arith(ArithOp::Div, &operands, span),
            BinaryOp::FloorDiv => self.arith(ArithOp::FloorDiv, &operands, span),
            BinaryOp::Rem => self.arith(ArithOp::Rem, &operands, span),
            BinaryOp::Pow => self.arith(ArithOp::Pow, &operands, span),
            BinaryOp::Eq => self.compare(CmpOp::Eq, &operands, span),
            BinaryOp::Ne => self.compare(CmpOp::Ne, &operands, span),
            BinaryOp::Lt => self.compare(CmpOp::Lt, &operands, span),
            BinaryOp::Le => self.compare(CmpOp::Le, &operands, span),
            BinaryOp::Gt => self.compare(CmpOp::Gt, &operands, span),
            BinaryOp::Ge => self.compare(CmpOp::Ge, &operands, span),
        };
        result.unwrap_or_else(|| {
            self.not_numbers(op, &operands);
            Typed::ERROR
        })
    }

    /// Arithmetic. Integers stay integers, except under `/`; otherwise any
    /// integer operand is converted to a float. `None` if an operand is not
    /// a number.
    fn arith(&mut self, op: ArithOp, operands: &Operands, span: Span) -> Option<Typed> {
        let left = operands.left.ty.num_kind()?;
        let right = operands.right.ty.num_kind()?;
        if left == NumKind::Int && right == NumKind::Int {
            let ty = if op == ArithOp::Div {
                Ty::Float
            } else {
                Ty::Int
            };
            let node = self.add(
                NodeKind::Arith(op, NumKind::Int, operands.left.node, operands.right.node),
                span,
            );
            return Some(Typed::new(node, ty));
        }
        let left = self.as_float(&operands.left);
        let right = self.as_float(&operands.right);
        let node = self.add(NodeKind::Arith(op, NumKind::Float, left, right), span);
        Some(Typed::new(node, Ty::Float))
    }

    fn as_float(&mut self, operand: &Operand) -> NodeId {
        match operand.ty {
            Ty::Int => self.add(NodeKind::IntToFloat(operand.node), operand.span),
            _ => operand.node,
        }
    }

    /// A comparison. Numbers of either kind compare with each other exactly;
    /// booleans compare with booleans for equality only. `None` if the
    /// operands cannot be compared.
    fn compare(&mut self, op: CmpOp, operands: &Operands, span: Span) -> Option<Typed> {
        let kind = match (operands.left.ty, operands.right.ty) {
            (Ty::Int, Ty::Int) => CmpKind::Int,
            (Ty::Float, Ty::Float) => CmpKind::Float,
            (Ty::Int, Ty::Float) => CmpKind::IntFloat,
            (Ty::Float, Ty::Int) => CmpKind::FloatInt,
            (Ty::Bool, Ty::Bool) if matches!(op, CmpOp::Eq | CmpOp::Ne) => CmpKind::Bool,
            _ => return None,
        };
        let node = self.add(
            NodeKind::Compare(op, kind, operands.left.node, operands.right.node),
            span,
        );
        Some(Typed::new(node, Ty::Bool))
    }

    /// Reports operands that do not fit `op`.
    fn not_numbers(&mut self, op: BinaryOp, operands: &Operands) {
        let symbol = op.symbol();
        let (left, right) = (&operands.left, &operands.right);
        let equality = matches!(op, BinaryOp::Eq | BinaryOp::Ne);
        let left_is_number = left.ty.num_kind().is_some();
        let right_is_number = right.ty.num_kind().is_some();

        // `==` between a number and a boolean: the mismatch is the problem.
        if equality && left_is_number != right_is_number {
            self.diagnostics.push(
                Diagnostic::error(
                    format!(
                        "`{symbol}` cannot compare `{}` with `{}`",
                        left.ty, right.ty
                    ),
                    right.span,
                )
                .with_primary_label(format!("this is {}", right.ty.with_article()))
                .with_label(left.span, format!("this is {}", left.ty.with_article())),
            );
            return;
        }

        // Otherwise an operator that needs numbers was given something else.
        let culprit = if left_is_number { right } else { left };
        let mut diagnostic = Diagnostic::error(
            format!("`{symbol}` works on numbers, not `{}`", culprit.ty),
            culprit.span,
        )
        .with_primary_label(format!("this is {}", culprit.ty.with_article()));
        if !left_is_number && !right_is_number {
            diagnostic =
                diagnostic.with_label(right.span, format!("this is {}", right.ty.with_article()));
        }
        self.diagnostics.push(diagnostic);
    }
}

fn is_comparison(op: BinaryOp) -> bool {
    matches!(
        op,
        BinaryOp::Eq | BinaryOp::Ne | BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge
    )
}

struct Operand {
    node: NodeId,
    ty: Ty,
    span: Span,
}

struct Operands {
    left: Operand,
    right: Operand,
}
