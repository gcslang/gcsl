//! Checking expressions.

use gcsl2_diagnostics::{Diagnostic, Span};
use gcsl2_runtime::ir::{
    ArithOp, CmpKind, CmpOp, ExitKind, JoinKind, NodeId, NodeKind, NumKind, TypeTest,
};
use gcsl2_runtime::{ArithError, Float, Int, MAX_INT_BITS, Value};
use gcsl2_syntax::SyntaxKind;
use gcsl2_syntax::ast::{
    BinaryExpr, BinaryOp, CompareOp, ComparisonExpr, Expr, FieldExpr, Literal, PrefixExpr, PrefixOp,
};
use gcsl2_syntax::literal::{Number, parse_number};
use gcsl2_syntax::name;

use crate::flow::Facts;
use crate::list::has_range;
use crate::suggest::similar;
use crate::ty::Literal as LiteralTy;
use crate::{Checker, Ty, Typed};

#[derive(Clone)]
pub(crate) struct Operand {
    pub(crate) node: NodeId,
    pub(crate) ty: Ty,
    pub(crate) span: Span,
}

pub(crate) struct Operands {
    pub(crate) left: Operand,
    pub(crate) right: Operand,
}

impl Checker<'_> {
    /// Checks `expr`. Checking recurses on the thread's stack, as deeply as
    /// the expression nests: see [`Checker::nest`], which bounds it.
    pub(crate) fn expr(&mut self, expr: &Expr) -> Typed {
        self.statement_guards = Default::default();
        // What each kind of expression takes of the stack, per level, in
        // units of about a kibibyte of a build without optimizations. A
        // lambda's cost is taken where its body is checked.
        let cost = match expr {
            Expr::For(_) | Expr::While(_) | Expr::Parallel(_) => 18,
            Expr::Call(_) => 12,
            Expr::Match(_) | Expr::Construct(_) => 8,
            Expr::If(_) => 7,
            _ => 5,
        };
        if !self.nest(cost, expr.syntax()) {
            return Typed::ERROR;
        }
        let mut typed = self.expr_nested(expr);
        if self.explaining.is_some() {
            self.note_part(expr, &mut typed);
        }
        // Blocks and choices pass their guards on. A call's arguments
        // may never run, so only its own result decides whether a call
        // used as a statement must run. In particular, whether a helper
        // can throw should not change the meaning of calling it.
        match expr {
            Expr::Paren(_)
            | Expr::Block(_)
            | Expr::If(_)
            | Expr::Match(_)
            | Expr::For(_)
            | Expr::While(_) => {}
            _ => {
                self.statement_guards = Default::default();
                if matches!(expr, Expr::Call(_) | Expr::Assert(_) | Expr::Try(_)) {
                    self.statement_guards.result = matches!(typed.ty.unfold(), Ty::Object(row)
                        if row.is_plain() && row.fields().is_empty() && row.definitions().is_empty());
                }
            }
        }
        self.depth -= cost;
        if self.recorder.is_some() {
            self.note_expr(expr, &typed);
        }
        typed
    }

    fn expr_nested(&mut self, expr: &Expr) -> Typed {
        // Only a block, a branch or an arm passes control position on.
        let control = std::mem::take(&mut self.flow.control);
        // An `if`, a `match` or a block with ordered code in it runs where
        // it is written: in control position, its steps are items of the
        // plan already.
        if !control && matches!(expr, Expr::If(_) | Expr::Match(_) | Expr::Block(_)) {
            let mark = self.steps_mark();
            let typed = self.expr_kind(expr, control);
            let span = self.span(expr.syntax());
            return self.step_if_stepped(mark, typed, span);
        }
        self.expr_kind(expr, control)
    }

    fn expr_kind(&mut self, expr: &Expr, control: bool) -> Typed {
        match expr {
            Expr::Literal(literal) => self.literal(literal),
            Expr::Name(name) => self.name_ref(name),
            Expr::Paren(paren) => paren.expr().map_or(Typed::ERROR, |inner| self.expr(&inner)),
            Expr::Block(block) => {
                let statements: Vec<_> = block.statements().collect();
                let span = self.span(block.syntax());
                self.scopes.push();
                if self.recorder.is_some() {
                    let inside = self.inside_braces(block.syntax());
                    self.note_scope(inside, true);
                }
                let typed = self.block(&statements, span, control);
                self.pop_scope();
                typed
            }
            Expr::Field(field) => self.field(field),
            Expr::Prefix(prefix) => self.prefix(prefix),
            Expr::Binary(binary) => self.binary(binary),
            Expr::Comparison(comparison) => self.comparison(comparison),
            Expr::String(string) => self.string(string),
            Expr::If(expr) => self.if_expr(expr, control),
            Expr::Is(expr) => self.is_expr(expr),
            Expr::List(list) => self.list(list),
            Expr::Index(index) => self.index(index),
            Expr::Range(range) => self.range(range),
            Expr::Match(expr) => self.match_expr(expr, control),
            Expr::For(expr) => self.for_expr(expr, control),
            Expr::While(expr) => self.while_expr(expr, control),
            Expr::Break(expr) => self.leave(expr.syntax(), ExitKind::Stop, control),
            Expr::Continue(expr) => self.leave(expr.syntax(), ExitKind::Skip, control),
            Expr::Call(call) => self.call(call),
            Expr::Lambda(lambda) => self.lambda(lambda, None),
            Expr::Return(expr) => self.return_expr(expr, control),
            Expr::This(expr) => self.this_expr(expr.syntax()),
            Expr::Path(expr) => {
                let span = self.span(expr.syntax());
                match self.path_type(expr, true) {
                    Some(ty) => self.type_value(&ty, span),
                    None => Typed::ERROR,
                }
            }
            Expr::Generic(expr) => self.generic_expr(expr),
            Expr::Construct(expr) => self.construct(expr),
            Expr::TypeValue(expr) => {
                let span = self.span(expr.syntax());
                match expr.ty().and_then(|ty| self.type_expr(&ty, true)) {
                    Some(ty) => self.type_value(&ty, span),
                    None => Typed::ERROR,
                }
            }
            Expr::Typeof(expr) => self.typeof_expr(expr),
            Expr::Ascribe(expr) => self.ascribe(expr),
            Expr::Throw(expr) => self.throw_expr(expr),
            Expr::Abort(expr) => self.abort_expr(expr),
            Expr::Try(expr) => self.try_expr(expr),
            Expr::Parallel(expr) => self.parallel_expr(expr),
            Expr::Assert(expr) => self.assert_expr(expr),
            Expr::KindedName(expr) => self.kinded_name(expr),
            Expr::KindedField(expr) => self.kinded_field(expr),
        }
    }

    /// `f<Int>` or `List<Int>`: a generic definition or a type, given
    /// types.
    fn generic_expr(&mut self, expr: &gcsl2_syntax::ast::GenericExpr) -> Typed {
        let span = self.span(expr.syntax());
        let target = expr.target();
        let name = match &target {
            Some(Expr::Name(name)) => name.clone(),
            Some(Expr::Path(path)) => {
                return match self.applied_path_type(path, &expr.args(), span, true) {
                    Some(ty) => self.type_value(&ty, span),
                    None => Typed::ERROR,
                };
            }
            Some(other) => return self.not_built(other.syntax(), "types given to this"),
            None => return Typed::ERROR,
        };
        let name_span = self.span(name.syntax());
        let is_type = name
            .text()
            .and_then(|text| self.resolve_type_name(&text, name_span, false))
            .is_some_and(|(_, id)| self.scopes.bindings[id.0].ty_binding.is_some());
        if is_type {
            return match self.applied_type(&name, &expr.args(), span, true) {
                Some(ty) => self.type_value(&ty, span),
                None => Typed::ERROR,
            };
        }
        self.generic_ok = Some(name.syntax().text_range());
        let typed = self.name_ref(&name);
        self.generic_ok = None;
        let function = match &typed.ty {
            Ty::Function(function) if !function.type_params.is_empty() => function.clone(),
            Ty::Error => return Typed::ERROR,
            other => {
                let text = name.text().unwrap_or_default();
                self.report(Diagnostic::error(
                    format!(
                        "only a generic function or a type can be given types, and {} is {}",
                        quoted(&text),
                        other.with_article()
                    ),
                    span,
                ));
                return Typed::ERROR;
            }
        };
        match self.apply_type_args(&function, &expr.args(), span) {
            Some(instance) => Typed {
                node: typed.node,
                ty: Ty::Function(instance),
            },
            None => Typed::ERROR,
        }
    }

    /// Checks `expr` as an operand, with its span.
    pub(crate) fn operand(&mut self, expr: &Expr) -> Option<Operand> {
        let typed = self.expr(expr);
        Some(Operand {
            node: typed.node?,
            ty: typed.ty,
            span: self.span(expr.syntax()),
        })
    }

    fn literal(&mut self, literal: &Literal) -> Typed {
        let token = literal.token();
        let span = Span::new(self.file, token.text_range());
        let (value, ty) = match token.kind() {
            SyntaxKind::TrueKw => (Value::Bool(true), Ty::Literal(LiteralTy::Bool(true))),
            SyntaxKind::FalseKw => (Value::Bool(false), Ty::Literal(LiteralTy::Bool(false))),
            SyntaxKind::NoneKw => (Value::None, Ty::None),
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
                Ok(value) => Some((
                    Value::Int(value.clone()),
                    Ty::Literal(LiteralTy::Int(value)),
                )),
                Err(ArithError::IntTooLarge) => {
                    self.report(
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
                    self.report(
                        Diagnostic::error("this float is too large", span)
                            .with_primary_label("the largest float is about `1.8e308`"),
                    );
                    None
                }
            }
        }
    }

    /// `object.field`, or `object?.field`, which gives `none` if the
    /// object is `none`.
    ///
    /// A field is read by name, since objects of one type can hold their
    /// fields in different orders: a union's members can, and so can an
    /// object narrowed from `Any`. A field every member of a union of
    /// objects has can be read, and has the union of their types for it.
    fn field(&mut self, field: &FieldExpr) -> Typed {
        if let Some(computed) = field.computed() {
            let object = field.object().and_then(|object| self.operand(&object));
            let key_expr = computed.expr();
            let key = key_expr.as_ref().map_or(Typed::ERROR, |key| self.expr(key));
            let (Some(object), Some(key_expr)) = (object, key_expr) else {
                return Typed::ERROR;
            };
            let span = self.span(field.syntax());
            let key_span = self.span(key_expr.syntax());
            return self.computed_field(&object, &key, key_span, span);
        }
        let optional = field.question_dot().is_some();
        let (Some(object), Some(name_ref)) = (field.object(), field.field()) else {
            if let Some(object) = field.object() {
                let typed = self.expr(&object);
                self.note_receiver(&object, &typed.ty, optional);
            }
            return Typed::ERROR;
        };
        // A name of an imported directory is read from it directly, which
        // works while it is being checked.
        if !optional && let Some(unit) = self.imported_unit(&object) {
            self.note_receiver(&object, &Ty::Error, false);
            let Some(member) = name_ref.text() else {
                return Typed::ERROR;
            };
            let span = self.span(name_ref.syntax());
            return self.unit_member(unit, &member, span);
        }
        let object_expr = object;
        // A generic type named before a dot can leave out its arguments.
        if let Expr::Name(name) = &object_expr {
            self.open_type_ok = Some(name.syntax().text_range());
        }
        let object = self.operand(&object_expr);
        self.open_type_ok = None;
        let Some(object) = object else {
            return Typed::ERROR;
        };
        self.note_receiver(&object_expr, &object.ty, optional);
        let Some(field_name) = name_ref.text() else {
            return Typed::ERROR;
        };
        let span = self.span(field.syntax());
        if object.ty == Ty::Never {
            return self.diverge(&[object.node], span);
        }
        if let Some(question_dot) = field.question_dot() {
            let question_dot = Span::new(self.file, question_dot.text_range());
            if !object.ty.test_members().contains(&Ty::None) {
                // Nothing to do for `none`: a plain read is meant.
                self.report(
                    Diagnostic::warning(
                        format!(
                            "`?.` reads a field unless the object is `none`, but this is never `none`: it is {}",
                            object.ty.with_article()
                        ),
                        question_dot,
                    )
                    .with_suggestion("use `.`", question_dot, "."),
                );
            } else {
                let base = object.ty.subtract(&Ty::None);
                let slot = self.slot(object.node);
                let operand = Operand {
                    node: self.load(slot, object.span),
                    ty: base,
                    span: object.span,
                };
                let Some(read) = self.member(&operand, &field_name, &name_ref, span) else {
                    return Typed::ERROR;
                };
                self.report_uncalled_dispatch(span);
                let value = self.load(slot, object.span);
                let is_none = self.add(NodeKind::Is(vec![TypeTest::None], value), span);
                let none = self.add(NodeKind::Const(Value::None), span);
                let node = self.add(
                    NodeKind::If {
                        condition: is_none,
                        branches: [none, read.node.expect("a field read has a node")],
                    },
                    span,
                );
                return Typed::new(node, Ty::union([read.ty, Ty::None]));
            }
        }
        let typed = self
            .member(&object, &field_name, &name_ref, span)
            .unwrap_or(Typed::ERROR);
        if self.method_callee != Some(span) {
            self.report_uncalled_dispatch(span);
        }
        if self.recorder.is_some() && field.question_dot().is_none() {
            self.note_dotted_read(field);
        }
        typed
    }

    /// The field `name` of `object`, which `name_ref` names, read at
    /// `span`; `None` if it cannot be, having reported it.
    pub(crate) fn read_field(
        &mut self,
        object: &Operand,
        name: &str,
        name_ref: &gcsl2_syntax::ast::NameRef,
        span: Span,
    ) -> Option<Typed> {
        let name_span = self.span(name_ref.syntax());
        // A distinct type's value is read as its payload, and a type
        // parameter's as its bound.
        let operational = object.ty.operational();
        let members = operational.members();
        let not_object = members
            .iter()
            .find(|member| !matches!(member, Ty::Object(_) | Ty::Error));
        if let Some(member) = not_object.or(match object.ty {
            Ty::Never => Some(&Ty::Never),
            _ => None,
        }) {
            let diagnostic = if *member == Ty::None {
                let dot = name_ref
                    .syntax()
                    .prev_sibling_or_token()
                    .filter(|dot| dot.kind() == gcsl2_syntax::SyntaxKind::Dot);
                let mut diagnostic = Diagnostic::error(
                    "`.` reads a field of an object, but this can be `none`",
                    name_span,
                )
                .with_label(object.span, format!("this is `{}`", object.ty));
                if let Some(dot) = dot {
                    diagnostic = diagnostic.with_possible_suggestion(
                        "to give `none` when it is `none`, use `?.`",
                        Span::new(self.file, dot.text_range()),
                        "?.",
                    );
                }
                diagnostic
            } else if *member == Ty::Any && self.method_callee == Some(span) {
                // A method's call: about methods, not fields.
                Diagnostic::error(
                    format!(
                        "a value of type `Any` has no methods to call, such as {}",
                        quoted(name)
                    ),
                    name_span,
                )
                .with_label(object.span, "this is `Any`")
                .with_help(
                    "a value of type `Any` can only be passed on until `is` tells its type, as in `if x is Int { x.toString() }`",
                )
            } else {
                let what = if object.ty.has_multiple_members() {
                    format!("this can be {}", member.with_article())
                } else {
                    format!("this is {}", object.ty.with_article())
                };
                let diagnostic = if self.method_callee == Some(span) {
                    self.unknown_method(&object.ty, name, span, name_span)
                } else {
                    None
                }
                .unwrap_or_else(|| {
                    Diagnostic::error(
                        format!(
                            "`.` reads a field of an object, not of {}",
                            member.with_article()
                        ),
                        name_span,
                    )
                })
                .with_label(object.span, what);
                if *member == Ty::Any {
                    diagnostic.with_help(
                        "a value of type `Any` can only be passed on until `is` tells its type, as in `if x is { name: String } { … }`",
                    )
                } else if let Some(unit) = self.hidden_extension(member, name) {
                    diagnostic.with_help(format!(
                        "an `impl` in `{}` gives it a method {}, which is found only where that directory is in scope: import it",
                        self.modules.unit(unit).name,
                        quoted(name)
                    ))
                } else {
                    diagnostic
                }
            };
            self.report(self.blame(diagnostic, &[object.span]));
            return None;
        }
        if object.ty == Ty::Error {
            return None;
        }
        // A field a type for other fields takes may be there.
        if object.ty.field(name).is_none()
            && let Some(typed) = self.read_through_rests(object, name, span)
        {
            return Some(typed);
        }
        let Some(ty) = object.ty.field(name) else {
            let lacking = members.iter().find(|member| match member {
                Ty::Object(object) => object.field(name).is_none(),
                _ => false,
            });
            let some_have = lacking.is_some()
                && object.ty.test_members().iter().any(|member| match member {
                    Ty::Object(object) => object.field(name).is_some(),
                    _ => false,
                });
            let mut diagnostic = if some_have {
                Diagnostic::error(
                    format!("not every object this can be has a field {}", quoted(name)),
                    name_span,
                )
                .with_label(
                    object.span,
                    format!(
                        "this can be `{}`",
                        lacking.expect("a member lacks the field")
                    ),
                )
                .with_help(format!(
                    "narrow the value first, with `match`, or as in `if x is {{ {}: Any }} {{ … }}`",
                    name::display(name)
                ))
            } else {
                Diagnostic::error(
                    format!("this object has no field {}", quoted(name)),
                    name_span,
                )
                .with_label(object.span, format!("this is `{}`", object.ty))
            };
            if !some_have {
                let mut names: Vec<&str> = Vec::new();
                for member in members.iter() {
                    if let Ty::Object(object) = member {
                        names.extend(object.fields().iter().map(|(name, _)| &**name));
                    }
                }
                if let Some(similar) = similar(name, names) {
                    diagnostic = diagnostic.with_possible_suggestion(
                        format!("a field with a similar name exists: {}", quoted(similar)),
                        name_span,
                        name::display(similar),
                    );
                }
            }
            self.report(self.blame(diagnostic, &[object.span]));
            return None;
        };
        let hint = members
            .iter()
            .find_map(|member| match member {
                Ty::Object(object) => object.field(name).map(|(index, _)| index),
                _ => None,
            })
            .unwrap_or(0);
        let node = self.add(
            NodeKind::FieldNamed {
                object: object.node,
                name: name.into(),
                hint: u32::try_from(hint).expect("objects have fewer than 2 ** 32 fields"),
                // A function in an object read from it stays bound to it.
                bind: crate::block::has_function(&ty),
            },
            span,
        );
        self.note_field(name_span, &object.ty, name, crate::facts::Access::Read);
        Some(Typed::new(node, ty))
    }

    fn prefix(&mut self, prefix: &PrefixExpr) -> Typed {
        let (Some((op, _)), Some(operand)) = (prefix.op(), prefix.operand()) else {
            return Typed::ERROR;
        };
        let Some(operand) = self.operand(&operand) else {
            return Typed::ERROR;
        };
        let span = self.span(prefix.syntax());
        if operand.ty == Ty::Never {
            return self.diverge(&[operand.node], span);
        }
        // `-x` and `not x` go through `Negate` and `Not` for a type of its
        // own with an `impl` of its own, and where the language's own rules
        // do not apply.
        let (trait_name, method, shown) = match op {
            PrefixOp::Neg => ("Negate", "negate", "`-`"),
            PrefixOp::Not => ("Not", "invert", "`not`"),
        };
        let fixed = Self::fixed_behavior(&operand.ty);
        let widened = operand.ty.operational().widen();
        let number = NumericOperand::of(&widened);
        let native = match op {
            PrefixOp::Neg => number.is_some(),
            PrefixOp::Not => widened == Ty::Bool,
        };
        let through_trait = if native {
            self.has_own_behavior(&operand.ty, trait_name, method)
        } else {
            self.behavior_applies(&operand.ty, trait_name, method)
        };
        if !fixed
            && through_trait
            && let Some(typed) = self.behavior_call(trait_name, method, &operand, &[], shown, span)
        {
            return typed;
        }
        match (op, number) {
            (PrefixOp::Neg, Some(NumericOperand::Known(kind))) => {
                // A negated integer literal is a literal too: `-1`.
                let ty = match &operand.ty {
                    Ty::Literal(LiteralTy::Int(value)) => Ty::Literal(LiteralTy::Int(value.neg())),
                    other => other.widen(),
                };
                Typed::new(self.add(NodeKind::Neg(kind, operand.node), span), ty)
            }
            // An `Int | Float` stays one.
            (PrefixOp::Neg, Some(NumericOperand::Mixed)) => Typed::new(
                self.add(NodeKind::Neg(NumKind::Float, operand.node), span),
                widened,
            ),
            (PrefixOp::Not, _) if native => {
                Typed::new(self.add(NodeKind::Not(operand.node), span), Ty::Bool)
            }
            (PrefixOp::Neg, _) => {
                self.wrong_operands("-", "numbers", &operand, None);
                Typed::ERROR
            }
            (PrefixOp::Not, _) => {
                self.wrong_operands("not", "`Bool`", &operand, None);
                Typed::ERROR
            }
        }
    }

    /// A binary operation, or a chain of operators that group to the left,
    /// as in `a + b - c`, which is checked from its first operand on: the
    /// syntax tree holds the chain as one node, so however long it is,
    /// checking it takes the stack of one operation.
    fn binary(&mut self, binary: &BinaryExpr) -> Typed {
        let (first, steps) = binary.chain();
        if let Some((op, _, _)) = steps.first()
            && matches!(op, BinaryOp::Pow | BinaryOp::Coalesce)
        {
            return self.right_chain(binary, first, steps);
        }
        let start = binary.syntax().text_range().start();
        let mut left = match &first {
            Some(first) => self.expr(first),
            None => Typed::ERROR,
        };
        let mut left_span = first.as_ref().map_or_else(
            || self.span(binary.syntax()),
            |first| self.span(first.syntax()),
        );
        // What the left operand tells about types, for `and` and `or`.
        let mut left_facts: Option<Facts> = None;
        for (op, _, operand) in steps {
            // A missing operand has been reported by the parser.
            let Some(rhs) = operand else {
                left = Typed::ERROR;
                continue;
            };
            // The right operand of `and` is only computed if the left is
            // true, and that of `or` only if it is false, which may narrow
            // types.
            let facts = matches!(op, BinaryOp::And | BinaryOp::Or).then(|| {
                left_facts.take().unwrap_or_else(|| match &first {
                    Some(first) => self.facts(first),
                    None => Facts::default(),
                })
            });
            let narrowings = self.flow.narrowings.len();
            match (&facts, op) {
                (Some(facts), BinaryOp::And) => self.assume(&facts.when_true),
                (Some(facts), BinaryOp::Or) => self.assume(&facts.when_false),
                _ => {}
            }
            // Its steps run only if it is computed, and then the whole runs
            // where it is written.
            let mark = self.steps_mark();
            let right = if facts.is_some() {
                let rhs_span = self.span(rhs.syntax());
                let typed = self.lazily(false, rhs_span, |this| this.expr(&rhs));
                typed.node.map(|node| Operand {
                    node,
                    ty: typed.ty,
                    span: rhs_span,
                })
            } else {
                self.operand(&rhs)
            };
            let stepped = facts.is_some() && self.stepped_since(mark);
            self.flow.narrowings.truncate(narrowings);
            left_facts = facts.map(|facts| {
                let right_facts = self.facts(&rhs);
                facts.joined(op, right_facts)
            });
            let span = Span::new(
                self.file,
                gcsl2_diagnostics::TextRange::new(start, rhs.syntax().text_range().end()),
            );
            left = match (left.node, right) {
                (Some(node), Some(right)) => {
                    let operands = Operands {
                        left: Operand {
                            node,
                            ty: left.ty,
                            span: left_span,
                        },
                        right,
                    };
                    self.binary_op(op, &operands, span)
                }
                _ => Typed::ERROR,
            };
            if stepped {
                left = self.step(left, span);
            }
            left_span = span;
        }
        left
    }

    /// A chain of an operator that groups to the right, `**` or `??`, as in
    /// `a ** b ** c`, which is `a ** (b ** c)`. Its operands are checked in
    /// order, then joined from the last, without recursing however long
    /// the chain is.
    fn right_chain(
        &mut self,
        binary: &BinaryExpr,
        first: Option<Expr>,
        steps: Vec<gcsl2_syntax::ast::BinaryStep>,
    ) -> Typed {
        let mut operands: Vec<(Option<Operand>, Span)> = Vec::with_capacity(steps.len() + 1);
        let mut ops = Vec::with_capacity(steps.len());
        let mut missing = false;
        // Each operand of `??` after the first is computed only if those
        // before it are `none`, so its steps run only then, and the whole
        // runs where it is written.
        let coalesce = steps
            .first()
            .is_some_and(|(op, _, _)| *op == BinaryOp::Coalesce);
        let mark = self.steps_mark();
        let mut start = None;
        for (index, expr) in first
            .into_iter()
            .chain(steps.iter().filter_map(|(_, _, operand)| operand.clone()))
            .enumerate()
        {
            let span = self.span(expr.syntax());
            start.get_or_insert(span.range.start());
            let operand = if coalesce && index > 0 {
                let typed = self.lazily(false, span, |this| this.expr(&expr));
                typed.node.map(|node| Operand {
                    node,
                    ty: typed.ty,
                    span,
                })
            } else {
                self.operand(&expr)
            };
            operands.push((operand, span));
        }
        for (op, _, operand) in &steps {
            ops.push(*op);
            missing |= operand.is_none();
        }
        // A missing operand has been reported by the parser.
        if missing || operands.len() != ops.len() + 1 {
            return Typed::ERROR;
        }
        let (last, end_span) = operands.pop().expect("there are operands");
        let mut right = last;
        let end = end_span.range.end();
        // Each unused default is a suffix of this same chain. Look for
        // comments only on a warning, and only once even for a long chain.
        let last_comment = std::cell::LazyCell::new(|| {
            binary
                .syntax()
                .descendants_with_tokens()
                .filter(|element| element.kind() == SyntaxKind::Comment)
                .map(|element| element.text_range().start())
                .filter(|at| *at < end)
                .last()
        });
        while let (Some((left, left_span)), Some(op)) = (operands.pop(), ops.pop()) {
            let span = Span::new(
                self.file,
                gcsl2_diagnostics::TextRange::new(left_span.range.start(), end),
            );
            right = match (left, right) {
                (Some(left), Some(right)) => {
                    let removable = || last_comment.is_none_or(|at| at < left_span.range.end());
                    let typed = self.apply_binary(op, &Operands { left, right }, span, &removable);
                    typed.node.map(|node| Operand {
                        node,
                        ty: typed.ty,
                        span,
                    })
                }
                _ => None,
            };
        }
        let typed = right.map_or(Typed::ERROR, |operand| Typed::new(operand.node, operand.ty));
        if coalesce && self.stepped_since(mark) {
            let start = start.unwrap_or(end);
            let span = Span::new(self.file, gcsl2_diagnostics::TextRange::new(start, end));
            return self.step(typed, span);
        }
        typed
    }

    /// An operation at `span` on `operands`, of which one has the type
    /// `Never`: it never gives a value, so it is not checked further.
    pub(crate) fn diverge(&mut self, operands: &[NodeId], span: Span) -> Typed {
        let node = self.add(NodeKind::Diverge(operands.to_vec()), span);
        Typed::new(node, Ty::Never)
    }

    /// `op` applied to `operands`, at `span`.
    ///
    /// An operand of type `Never` never gives a value, as in code that
    /// never runs, such as `x + 1` in `if x == none { 0 } else { x + 1 }`
    /// with an `x` that is always `none`. Such code is not reported: an
    /// inferred type never constrains, so the code may be there for what
    /// `x` is later made.
    pub(crate) fn binary_op(&mut self, op: BinaryOp, operands: &Operands, span: Span) -> Typed {
        self.apply_binary(op, operands, span, &|| true)
    }

    fn apply_binary(
        &mut self,
        op: BinaryOp,
        operands: &Operands,
        span: Span,
        removable_default: &dyn Fn() -> bool,
    ) -> Typed {
        let (left, right) = (&operands.left, &operands.right);
        // A lambda's parameter with no type yet takes the type the other
        // operand's says.
        for (unknown, known) in [(left, right), (right, left)] {
            if unknown.ty != Ty::Error || known.ty == Ty::Error {
                continue;
            }
            let wanted = match op {
                BinaryOp::And | BinaryOp::Or => Some(Ty::Bool),
                BinaryOp::Coalesce => None,
                BinaryOp::In | BinaryOp::NotIn if std::ptr::eq(unknown, left) => known.ty.as_list(),
                BinaryOp::In | BinaryOp::NotIn => None,
                _ => Some(known.ty.clone()),
            };
            if let Some(wanted) = wanted {
                self.note_use(unknown.span, &wanted);
            }
            // On trial, the operation gives what it would with the other
            // operand's type, so that what follows learns from it too.
            if self.probe.is_some() {
                let ty = match op {
                    BinaryOp::And | BinaryOp::Or | BinaryOp::In | BinaryOp::NotIn => Ty::Bool,
                    BinaryOp::Div if known.ty.num_kind().is_some() => Ty::Float,
                    _ => known.ty.widen(),
                };
                // The node is never run: checking on trial is undone.
                return Typed::new(self.add(NodeKind::Unreachable, span), ty);
            }
        }
        let short_circuits = matches!(op, BinaryOp::And | BinaryOp::Or | BinaryOp::Coalesce);
        if left.ty == Ty::Never || (right.ty == Ty::Never && !short_circuits) {
            return self.diverge(&[left.node, right.node], span);
        }
        let arith = match op {
            BinaryOp::Add => ArithOp::Add,
            BinaryOp::Sub => ArithOp::Sub,
            BinaryOp::Mul => ArithOp::Mul,
            BinaryOp::Div => ArithOp::Div,
            BinaryOp::FloorDiv => ArithOp::FloorDiv,
            BinaryOp::Rem => ArithOp::Rem,
            BinaryOp::Pow => ArithOp::Pow,
            BinaryOp::And | BinaryOp::Or => return self.logical(op, operands, span),
            BinaryOp::In | BinaryOp::NotIn => return self.contains(op, operands, span),
            BinaryOp::Coalesce => return self.coalesce(operands, span, removable_default),
            BinaryOp::Union => {
                if let Some(union) = self.type_union(left, right, span) {
                    return union;
                }
                let culprit = if Self::dynamic_bound(&left.ty).is_some() {
                    right
                } else {
                    left
                };
                let diagnostic = Diagnostic::error(
                    format!(
                        "`|` joins types into a union, not {}",
                        culprit.ty.with_article()
                    ),
                    culprit.span,
                )
                .with_primary_label(format!("this is {}", culprit.ty.with_article()));
                self.report(self.blame(diagnostic, &[culprit.span]));
                return Typed::ERROR;
            }
        };
        // The language's own arithmetic, unless the left operand's type is
        // not only built-in types and has an `impl` of its own of the
        // operator's trait, as a distinct type can.
        let (trait_name, method) = operator_trait(op);
        let shown = format!("`{}`", op.symbol());
        let fixed = Self::fixed_behavior(&left.ty);
        if !fixed
            && self.has_own_behavior(&left.ty, trait_name, method)
            && let Some(typed) = self.behavior_call(
                trait_name,
                method,
                left,
                std::slice::from_ref(right),
                &shown,
                span,
            )
        {
            return typed;
        }
        if op == BinaryOp::Add
            && let Some(joined) = self.join_lists(operands, span)
        {
            return joined;
        }
        if op == BinaryOp::Add && operands.left.ty.is_string() && operands.right.ty.is_string() {
            let node = self.add(
                NodeKind::Join(JoinKind::String, operands.left.node, operands.right.node),
                span,
            );
            return Typed::new(node, Ty::String);
        }
        if let Some(typed) = self.arith(arith, operands, span) {
            return typed;
        }
        // Where the language's own rules do not apply, the operator's
        // trait is asked.
        if !fixed
            && self.behavior_applies(&left.ty, trait_name, method)
            && let Some(typed) = self.behavior_call(
                trait_name,
                method,
                left,
                std::slice::from_ref(right),
                &shown,
                span,
            )
        {
            return typed;
        }
        self.not_numbers(op.symbol(), operands);
        Typed::ERROR
    }

    /// `a ?? b`: `a`, unless it is `none`, in which case `b`, which is
    /// only computed then.
    fn coalesce(&mut self, operands: &Operands, span: Span, removable: &dyn Fn() -> bool) -> Typed {
        let (left, right) = (&operands.left, &operands.right);
        let may_be_none = left
            .ty
            .test_members()
            .iter()
            .any(|member| matches!(member, Ty::None | Ty::Any));
        if !may_be_none && left.ty != Ty::Error {
            let unused = Span::new(
                self.file,
                gcsl2_diagnostics::TextRange::new(left.span.range.end(), right.span.range.end()),
            );
            let mut warning = Diagnostic::warning(
                format!(
                    "`??` gives a default for `none`, but this is never `none`: it is {}",
                    left.ty.with_article()
                ),
                left.span,
            )
            .with_label(right.span, "so this is never used");
            if removable() {
                warning = warning.with_suggestion("remove the default", unused, "");
            }
            self.report(warning);
            return Typed::new(left.node, left.ty.clone());
        }
        let slot = self.slot(left.node);
        let value = self.load(slot, left.span);
        let is_none = self.add(NodeKind::Is(vec![TypeTest::None], value), span);
        let value = self.load(slot, left.span);
        let node = self.add(
            NodeKind::If {
                condition: is_none,
                branches: [right.node, value],
            },
            span,
        );
        Typed::new(
            node,
            Ty::union([left.ty.subtract(&Ty::None), right.ty.clone()]),
        )
    }

    /// `and` or `or`, on two booleans, or for another type, a call of its
    /// `And` or `Or`.
    fn logical(&mut self, op: BinaryOp, operands: &Operands, span: Span) -> Typed {
        let (left, right) = (&operands.left, &operands.right);
        let (trait_name, method) = operator_trait(op);
        if !left.ty.is_bool()
            && !Self::fixed_behavior(&left.ty)
            && self.behavior_applies(&left.ty, trait_name, method)
        {
            let shown = format!("`{}`", op.symbol());
            if let Some(typed) = self.behavior_call(
                trait_name,
                method,
                left,
                std::slice::from_ref(right),
                &shown,
                span,
            ) {
                return typed;
            }
        }
        // A right operand that never gives a value may not be needed.
        let right_is_bool = right.ty.is_bool() || right.ty == Ty::Never;
        match (left.ty.is_bool(), right_is_bool) {
            (true, true) => {
                let kind = if op == BinaryOp::And {
                    NodeKind::And(left.node, right.node)
                } else {
                    NodeKind::Or(left.node, right.node)
                };
                Typed::new(self.add(kind, span), Ty::Bool)
            }
            (true, false) => {
                self.wrong_operands(op.symbol(), "`Bool`", right, None);
                Typed::ERROR
            }
            (false, true) => {
                self.wrong_operands(op.symbol(), "`Bool`", left, None);
                Typed::ERROR
            }
            _ => {
                self.wrong_operands(op.symbol(), "`Bool`", left, Some(right));
                Typed::ERROR
            }
        }
    }

    /// A comparison, or a chain of them, each operand compared with the
    /// next.
    fn comparison(&mut self, comparison: &ComparisonExpr) -> Typed {
        let exprs: Vec<Expr> = comparison.operands().collect();
        let ops: Vec<CompareOp> = comparison.operators().map(|(op, _)| op).collect();
        // An operand after the second is computed only if the comparisons
        // before it hold, so its steps run only then, and the chain runs
        // where it is written.
        let mut later_mark = self.steps_mark();
        let operands: Vec<Option<Operand>> = exprs
            .iter()
            .enumerate()
            .map(|(index, expr)| {
                if index < 2 {
                    let operand = self.operand(expr);
                    later_mark = self.steps_mark();
                    return operand;
                }
                let span = self.span(expr.syntax());
                let typed = self.lazily(false, span, |this| this.expr(expr));
                typed.node.map(|node| Operand {
                    node,
                    ty: typed.ty,
                    span,
                })
            })
            .collect();
        let later_stepped = self.stepped_since(later_mark);
        // A missing operand, or a chain that cannot be one, has been
        // reported by the parser.
        let chains = ops.windows(2).all(|pair| pair[0].chains_with(pair[1]));
        if operands.len() != ops.len() + 1 || !chains {
            return Typed::ERROR;
        }
        let Some(operands) = operands.into_iter().collect::<Option<Vec<Operand>>>() else {
            return Typed::ERROR;
        };
        let span = self.span(comparison.syntax());
        // The first comparison is always made: if it never gives a value,
        // neither does the chain.
        if operands[..2].iter().any(|operand| operand.ty == Ty::Never) {
            return self.diverge(&[operands[0].node, operands[1].node], span);
        }

        for pair in operands.windows(2) {
            if pair[0].ty == Ty::Error && pair[1].ty != Ty::Error {
                self.note_use(pair[0].span, &pair[1].ty);
            } else if pair[1].ty == Ty::Error && pair[0].ty != Ty::Error {
                self.note_use(pair[1].span, &pair[0].ty);
            }
        }
        let mut comparisons = Vec::with_capacity(ops.len());
        // Whether each comparison calls the left operand's `compare`,
        // rather than following the language's own rules.
        let mut through_trait = Vec::with_capacity(ops.len());
        for (index, op) in ops.iter().enumerate() {
            let (left, right) = (&operands[index], &operands[index + 1]);
            // A later comparison with an operand that never gives a value
            // is never made, so how it would compare does not matter.
            if right.ty == Ty::Never {
                comparisons.push((cmp_op(*op), CmpKind::Deep));
                through_trait.push(false);
                continue;
            }
            // An ordering of a type of its own with its own `Comparable`,
            // or of a type the language's own rules do not order, such as
            // a list or a type parameter, calls `compare`.
            let ordering = !matches!(cmp_op(*op), CmpOp::Eq | CmpOp::Ne);
            let fixed = Self::fixed_behavior(&left.ty);
            let kind = cmp_kind(cmp_op(*op), &left.ty, &right.ty);
            let compare = ordering
                && !fixed
                && if kind.is_some() {
                    self.has_own_behavior(&left.ty, "Comparable", "compare")
                } else {
                    self.behavior_applies_with(&left.ty, "Comparable", "compare", true)
                };
            if compare {
                comparisons.push((cmp_op(*op), CmpKind::Int));
                through_trait.push(true);
                continue;
            }
            let Some(kind) = kind else {
                // Only the first pair at fault: an operand is in two pairs,
                // and one mistake is reported once.
                let pair = Operands {
                    left: left.clone(),
                    right: right.clone(),
                };
                self.not_numbers(op.symbol(), &pair);
                return Typed::ERROR;
            };
            comparisons.push((cmp_op(*op), kind));
            through_trait.push(false);
        }
        // An equality that compares deeply can meet values of a type that
        // says what it is compared by, if the program has one.
        let deep = comparisons
            .iter()
            .any(|(op, kind)| *kind == CmpKind::Deep && matches!(op, CmpOp::Eq | CmpOp::Ne));
        let by = if deep { self.equal_by(span) } else { None };
        if through_trait.contains(&true) || by.is_some() {
            let typed = self.trait_comparison(
                &operands,
                &comparisons,
                &through_trait,
                &ops,
                by.as_deref(),
                span,
            );
            if later_stepped {
                return self.step(typed, span);
            }
            return typed;
        }

        let node = if let [(op, kind)] = comparisons[..] {
            NodeKind::Compare(op, kind, operands[0].node, operands[1].node)
        } else {
            NodeKind::Chain(
                operands.iter().map(|operand| operand.node).collect(),
                comparisons,
            )
        };
        let typed = Typed::new(self.add(node, span), Ty::Bool);
        if later_stepped {
            return self.step(typed, span);
        }
        typed
    }

    /// A comparison, or a chain of them, at `span`, of `operands`, some of
    /// which call the left operand's `compare`, as `through_trait` says, or
    /// compare values of types that say what they are compared by, as `by`
    /// says: each comparison made in turn, `a < b < c` as `a < b and b <
    /// c`, with each operand computed once, and one that calls `compare`
    /// comparing its result with zero. `comparisons` holds each one's
    /// operator, and how the others compare.
    fn trait_comparison(
        &mut self,
        operands: &[Operand],
        comparisons: &[(CmpOp, CmpKind)],
        through_trait: &[bool],
        ops: &[CompareOp],
        by: Option<&gcsl2_runtime::ir::EqualBy>,
        span: Span,
    ) -> Typed {
        let slots: Vec<crate::SlotAt> = operands
            .iter()
            .map(|operand| self.slot(operand.node))
            .collect();
        let mut tests: Vec<NodeId> = Vec::with_capacity(comparisons.len());
        for (index, (&(op, kind), &trait_call)) in comparisons.iter().zip(through_trait).enumerate()
        {
            let read = |this: &mut Self, at: usize| Operand {
                node: this.load(slots[at], operands[at].span),
                ty: operands[at].ty.clone(),
                span: operands[at].span,
            };
            let (left, right) = (read(self, index), read(self, index + 1));
            let test = if trait_call {
                let shown = format!("`{}`", ops[index].symbol());
                let Some(call) = self.behavior_call(
                    "Comparable",
                    "compare",
                    &left,
                    std::slice::from_ref(&right),
                    &shown,
                    span,
                ) else {
                    return Typed::ERROR;
                };
                let Some(call) = call.node else {
                    return Typed::ERROR;
                };
                let zero = self.add(NodeKind::Const(Value::Int(Int::from(0))), span);
                self.add(NodeKind::Compare(op, CmpKind::Int, call, zero), span)
            } else if let Some(by) = by
                && kind == CmpKind::Deep
                && matches!(op, CmpOp::Eq | CmpOp::Ne)
            {
                self.add(
                    NodeKind::EqualBy {
                        negate: op == CmpOp::Ne,
                        left: left.node,
                        right: right.node,
                        by: Box::new(by.clone()),
                    },
                    span,
                )
            } else {
                self.add(NodeKind::Compare(op, kind, left.node, right.node), span)
            };
            tests.push(test);
        }
        // Each comparison is made only if those before it hold.
        let last = tests.pop().expect("a comparison has a test");
        let node = tests
            .into_iter()
            .rev()
            .fold(last, |rest, test| self.add(NodeKind::And(test, rest), span));
        Typed::new(node, Ty::Bool)
    }

    /// Arithmetic. Integers stay integers, except under `/`; otherwise any
    /// integer operand is converted to a float, including one of type `Int
    /// | Float`. `None` if an operand is not a number.
    fn arith(&mut self, op: ArithOp, operands: &Operands, span: Span) -> Option<Typed> {
        let left = NumericOperand::of(&operands.left.ty.operational().widen())?;
        let right = NumericOperand::of(&operands.right.ty.operational().widen())?;
        if left == NumericOperand::Known(NumKind::Int)
            && right == NumericOperand::Known(NumKind::Int)
        {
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
        let left = self.as_float(&operands.left, left);
        let right = self.as_float(&operands.right, right);
        let node = self.add(NodeKind::Arith(op, NumKind::Float, left, right), span);
        Some(Typed::new(node, Ty::Float))
    }

    fn as_float(&mut self, operand: &Operand, kind: NumericOperand) -> NodeId {
        match kind {
            NumericOperand::Known(NumKind::Int) => {
                self.add(NodeKind::IntToFloat(operand.node), operand.span)
            }
            // An `Int | Float` is converted if it is an integer.
            NumericOperand::Mixed => self.add(
                NodeKind::Coerce(
                    operand.node,
                    std::sync::Arc::new(gcsl2_runtime::ir::Coercion::Float),
                ),
                operand.span,
            ),
            NumericOperand::Known(NumKind::Float) => operand.node,
        }
    }

    /// Reports operands that do not fit the arithmetic or comparison
    /// operator `symbol`.
    fn not_numbers(&mut self, symbol: &str, operands: &Operands) {
        let (left, right) = (&operands.left, &operands.right);
        let equality = matches!(symbol, "==" | "!=");

        if equality && (has_range(&left.ty) || has_range(&right.ty)) {
            self.report(
                Diagnostic::error("ranges cannot be compared", left.span.cover(right.span))
                    .with_note("ranges are for iterating and slicing"),
            );
            return;
        }

        // `==` between values that are never equal: the mismatch is the
        // problem.
        if equality {
            let nominal = |ty: &Ty| {
                ty.test_members().iter().find_map(|member| match member {
                    Ty::Named(named) if !named.def.is_alias() => Some(member.clone()),
                    _ => None,
                })
            };
            let marked = nominal(&left.ty).or_else(|| nominal(&right.ty));
            let diagnostic = Diagnostic::error(
                format!(
                    "`{symbol}` cannot compare `{}` with `{}`",
                    left.ty.widen(),
                    right.ty.widen()
                ),
                right.span,
            )
            .with_primary_label(format!("this is {}", right.ty.with_article()))
            .with_label(left.span, format!("this is {}", left.ty.with_article()));
            let diagnostic = match marked {
                Some(marked) => diagnostic
                    .with_note(format!(
                        "a value of `{marked}` carries the mark of its type, so it is never equal to a value without it"
                    ))
                    .with_help(format!("to compare with a `{marked}`, make one, as in `{marked}{{ … }}`")),
                None => diagnostic,
            };
            self.report(self.blame(diagnostic, &[left.span, right.span]));
            return;
        }

        // `+` and the orderings also work on strings, and `+` on lists, but
        // not on one of those and a number.
        let takes_strings = matches!(symbol, "+" | "<" | "<=" | ">" | ">=");
        let takes_lists = symbol == "+";
        let wanted = match (takes_strings, takes_lists) {
            (_, true) => "numbers, strings and lists",
            (true, false) => "numbers and strings",
            (false, false) => "numbers",
        };
        let is_list = |ty: &Ty| matches!(ty.widen(), Ty::List(_));
        let fits = |ty: &Ty| {
            ty.num_kind().is_some()
                || (takes_strings && ty.is_string())
                || (takes_lists && is_list(ty))
        };
        if takes_strings && fits(&left.ty) && fits(&right.ty) {
            let verb = if symbol == "+" { "join" } else { "compare" };
            let mut diagnostic = Diagnostic::error(
                format!(
                    "`{symbol}` cannot {verb} `{}` and `{}`",
                    left.ty.widen(),
                    right.ty.widen()
                ),
                left.span.cover(right.span),
            )
            .with_label(left.span, format!("this is {}", left.ty.with_article()))
            .with_label(right.span, format!("this is {}", right.ty.with_article()));
            let number_and_string = |a: &Ty, b: &Ty| a.num_kind().is_some() && b.is_string();
            if symbol == "+"
                && (number_and_string(&left.ty, &right.ty)
                    || number_and_string(&right.ty, &left.ty))
            {
                diagnostic = diagnostic.with_help(
                    "to put a value in a string, interpolate it, as in `\"total: {n}\"`",
                );
            }
            self.report(self.blame(diagnostic, &[left.span, right.span]));
            return;
        }

        // Otherwise the operator was given something it does not work on.
        if fits(&left.ty) {
            self.wrong_operands(symbol, wanted, right, None);
        } else {
            let also = (!fits(&right.ty)).then_some(right);
            self.wrong_operands(symbol, wanted, left, also);
        }
    }

    /// Reports that the operator `symbol`, which works on `wanted`, was
    /// given `culprit`, and perhaps also `also`.
    pub(crate) fn wrong_operands(
        &mut self,
        symbol: &str,
        wanted: &str,
        culprit: &Operand,
        also: Option<&Operand>,
    ) {
        let mut diagnostic = Diagnostic::error(
            format!("`{symbol}` works on {wanted}, not `{}`", culprit.ty.widen()),
            culprit.span,
        )
        .with_primary_label(format!("this is {}", culprit.ty.with_article()));
        if culprit.ty == Ty::Any {
            diagnostic = diagnostic.with_help(
                "a value of type `Any` can only be passed on until `is` tells its type, as in `if x is Int { … }`",
            );
        }
        let mut spans = vec![culprit.span];
        if let Some(also) = also {
            diagnostic =
                diagnostic.with_label(also.span, format!("this is {}", also.ty.with_article()));
            spans.push(also.span);
        }
        self.report(self.blame(diagnostic, &spans));
    }
}

/// `name` quoted for a diagnostic's message: in backticks, as messages
/// quote code. A name that needs backticks in source is shown with just
/// those, which is also how it is written.
/// The prelude's trait behind the binary operator `op`, and its member.
fn operator_trait(op: BinaryOp) -> (&'static str, &'static str) {
    match op {
        BinaryOp::Add => ("Add", "add"),
        BinaryOp::Sub => ("Subtract", "subtract"),
        BinaryOp::Mul => ("Multiply", "multiply"),
        BinaryOp::Div => ("Divide", "divide"),
        BinaryOp::FloorDiv => ("FloorDivide", "floorDivide"),
        BinaryOp::Rem => ("Remainder", "remainder"),
        BinaryOp::Pow => ("Power", "power"),
        BinaryOp::And => ("And", "both"),
        BinaryOp::Or => ("Or", "either"),
        BinaryOp::In | BinaryOp::NotIn => ("Contains", "contains"),
        BinaryOp::Coalesce | BinaryOp::Union => ("", ""),
    }
}

/// A known numeric representation or `Int | Float`, which arithmetic
/// converts at runtime and comparison handles exactly.
#[derive(Clone, Copy, PartialEq, Eq)]
enum NumericOperand {
    Known(NumKind),
    Mixed,
}

impl NumericOperand {
    /// The operand's operational type has already been widened. Reuse it
    /// throughout dispatch and conversion, even for large literal unions.
    fn of(widened: &Ty) -> Option<Self> {
        match widened {
            Ty::Int => Some(Self::Known(NumKind::Int)),
            Ty::Float => Some(Self::Known(NumKind::Float)),
            Ty::Union(items) if matches!(&**items, [Ty::Int, Ty::Float] | [Ty::Float, Ty::Int]) => {
                Some(Self::Mixed)
            }
            _ => None,
        }
    }
}

pub(crate) fn quoted(name: &str) -> String {
    let shown = name::display(name);
    if shown.starts_with('`') {
        shown.into_owned()
    } else {
        format!("`{shown}`")
    }
}

fn cmp_op(op: CompareOp) -> CmpOp {
    match op {
        CompareOp::Eq => CmpOp::Eq,
        CompareOp::Ne => CmpOp::Ne,
        CompareOp::Lt => CmpOp::Lt,
        CompareOp::Le => CmpOp::Le,
        CompareOp::Gt => CmpOp::Gt,
        CompareOp::Ge => CmpOp::Ge,
    }
}

/// How `op` compares values of types `left` and `right`, if it can.
/// Numbers of either kind compare with each other exactly; strings compare
/// with strings; booleans compare with booleans for equality only. Any
/// other values that may be equal, such as `none` and a value that may be
/// `none`, compare for equality by their contents.
fn cmp_kind(op: CmpOp, left: &Ty, right: &Ty) -> Option<CmpKind> {
    let equality = matches!(op, CmpOp::Eq | CmpOp::Ne);
    // A distinct type's values carry a mark, which equality compares; an
    // ordering compares their payloads.
    let nominal = |ty: &Ty| {
        ty.test_members()
            .iter()
            .any(|member| matches!(member, Ty::Named(named) if !named.def.is_alias()))
    };
    if equality && (nominal(left) || nominal(right)) {
        return left.may_equal(right).then_some(CmpKind::Deep);
    }
    let (left, right) = (left.operational().widen(), right.operational().widen());
    Some(match (&left, &right) {
        (Ty::Int, Ty::Int) => CmpKind::Int,
        (Ty::Float, Ty::Float) => CmpKind::Float,
        (Ty::Int, Ty::Float) => CmpKind::IntFloat,
        (Ty::Float, Ty::Int) => CmpKind::FloatInt,
        // At least one operand can be either kind of number.
        _ if NumericOperand::of(&left).is_some() && NumericOperand::of(&right).is_some() => {
            CmpKind::Number
        }
        (Ty::Bool, Ty::Bool) if matches!(op, CmpOp::Eq | CmpOp::Ne) => CmpKind::Bool,
        (Ty::String, Ty::String) => CmpKind::String,
        _ if equality && left.may_equal(&right) && !has_range(&left) && !has_range(&right) => {
            CmpKind::Deep
        }
        _ => return None,
    })
}

#[test]
fn comparison_recognizes_either_order_of_a_widened_numeric_union() {
    let ints = || (0..64).map(|i| Ty::Literal(LiteralTy::Int(Int::from(i))));
    for mixed in [
        Ty::written_union(ints().chain([Ty::Float])),
        Ty::written_union([Ty::Float].into_iter().chain(ints())),
    ] {
        assert_eq!(
            cmp_kind(CmpOp::Eq, &mixed, &Ty::Float),
            Some(CmpKind::Number)
        );
        assert_eq!(cmp_kind(CmpOp::Lt, &Ty::Int, &mixed), Some(CmpKind::Number));
        assert_eq!(cmp_kind(CmpOp::Gt, &mixed, &Ty::String), None);
    }
    let integers = Ty::written_union(ints());
    assert_eq!(
        cmp_kind(CmpOp::Eq, &integers, &Ty::Float),
        Some(CmpKind::IntFloat)
    );
}
