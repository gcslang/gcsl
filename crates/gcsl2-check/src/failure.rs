//! Failure: `throw`, `try` and `catch`, and the errors code can throw.
//!
//! # The errors code can throw
//!
//! While code is checked, the errors it can throw are gathered, as members
//! of `Error`, in the innermost of a stack of sets: one for the file, and
//! one for each `try`'s body, each definition's body and each lambda's.
//! An operation that can fail, such as an index or a division, adds the
//! language's member for its failure where it is checked; a `throw` adds
//! what it throws; a call adds what its callee throws. A read of a binding
//! adds nothing: the binding's own value added its errors where it was
//! checked, if that was in the same body, and a value made elsewhere is
//! not this code's to fail. So a `try` can throw exactly the errors of the
//! code written in it, and a definition the errors of its body.
//!
//! The sets are an over-approximation in one way: a local that nothing
//! uses never runs, but its errors are counted.
//!
//! A callable's type says what a call of it throws: see [`Throws`]. A call
//! of a callable parameter throws whatever the argument given for it
//! throws, so a definition's errors can name its callable parameters,
//! which each call replaces with its arguments' errors. A definition that
//! calls itself is checked before its errors are known: a call of a
//! definition being checked adds nothing, which is the least fixed point
//! for one that calls itself. A callable whose errors cannot be known, as
//! one in a field whose written type gives none, throws `Error`: any.
//!
//! # What can fail while the program runs
//!
//! Separately, each node of the program is marked if its value, computed
//! in full, can fail, so that a `try` knows which parts of its result to
//! compute before it chooses a side: see [`gcsl2_runtime::ir`]. A node is
//! marked if its own operation can fail, if an operand is, or if it reads
//! a slot that is, unless that slot is outside the `try` or the function
//! it is in, where its failure is not this code's.

use std::sync::Arc;

use gcsl2_diagnostics::{Diagnostic, Span};
use gcsl2_runtime::ir::{
    ArithOp, BodyId, Dynamic, ListSource, NodeKind, NumKind, SlotRef, TryNode,
};
use gcsl2_runtime::{ErrorKind, Value};
use gcsl2_syntax::ast::{AbortExpr, ThrowExpr, ThrowsClause, TryExpr};

use crate::block::BindingId;
use crate::ty::{NamedTy, Throws};
use crate::{Checker, Ty, Typed};

/// The errors and steps of code, gathered as it is checked.
#[derive(Clone, Debug)]
pub(crate) struct Errors {
    /// The members of `Error` it can throw, as a union: `Never` if none.
    pub(crate) ty: Ty,
    /// The callable parameters whose calls it makes, by their bindings:
    /// what their arguments throw, it throws too.
    pub(crate) params: Vec<BindingId>,
    /// Where the first thing it does that is ordered is, if it does one:
    /// see [`Checker::call_ordered`].
    pub(crate) ordered: Option<Span>,
    /// How many steps it made: the ordered things in it, and the calls of
    /// call-only parameters that can be. See [`crate::steps`].
    pub(crate) steps: u32,
}

impl Errors {
    pub(crate) fn none() -> Self {
        Self {
            ty: Ty::Never,
            params: Vec::new(),
            ordered: None,
            steps: 0,
        }
    }

    fn add(&mut self, ty: &Ty) {
        if *ty != Ty::Never && *ty != Ty::Error {
            self.ty = Ty::union([self.ty.clone(), ty.clone()]);
        }
    }

    /// Whether anything can be thrown.
    pub(crate) fn can_throw(&self) -> bool {
        self.ty != Ty::Never || !self.params.is_empty()
    }

    fn add_param(&mut self, param: BindingId) {
        if !self.params.contains(&param) {
            self.params.push(param);
        }
    }
}

/// What a call gives one of its callee's parameters, as far as what the
/// callee throws is concerned.
#[derive(Clone, Debug)]
pub(crate) enum GivenArg {
    /// Nothing that matters: a value that is not a callable, or one left
    /// out.
    Nothing,
    /// A value of this type.
    Value(Ty),
    /// A callable parameter of a callable being checked, by its binding.
    Param(BindingId),
}

/// What a body of the program is, as far as where failures are handled is
/// concerned.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum BodyKind {
    /// A loop's body, which is part of the code around it.
    Loop,
    /// A `try`'s body, or its `catch`: a read of a slot outside it reads a
    /// value made elsewhere.
    Try,
}

/// What is known about a body's nodes: whether any can fail, and whether
/// one reads a slot from outside it that can.
#[derive(Clone, Copy, Default, Debug)]
pub(crate) struct BodyFails {
    pub(crate) any: bool,
    pub(crate) outer: bool,
}

impl Checker<'_> {
    /// `Error`, if the prelude has it: any member of it.
    pub(crate) fn error_ty(&self) -> Option<Ty> {
        let error = self.prelude.error.clone()?;
        Some(Ty::Named(Arc::new(NamedTy::new(error, Vec::new()))))
    }

    /// The member of the prelude's `Error` named `name`, which it declares.
    pub(crate) fn prelude_member_ty(&self, name: &str) -> Option<Ty> {
        self.prelude_member(name)
    }

    /// The member of the prelude's `Error` named `name`, which it declares.
    fn prelude_member(&self, name: &str) -> Option<Ty> {
        let def = self.prelude.members.get(name)?;
        Some(Ty::Named(Arc::new(NamedTy::new(def.clone(), Vec::new()))))
    }

    /// Records that the code being checked can throw `ty`, members of
    /// `Error`.
    pub(crate) fn throws(&mut self, ty: &Ty) {
        if let Some(errors) = self.throwing.last_mut() {
            errors.add(ty);
        }
    }

    /// Records that the code being checked can throw anything.
    pub(crate) fn throws_anything(&mut self) {
        if let Some(error) = self.error_ty() {
            self.throws(&error);
        }
    }

    /// Records that the code being checked calls the callable parameter
    /// `param`, so throws what its argument throws.
    pub(crate) fn throws_param(&mut self, param: BindingId) {
        if let Some(errors) = self.throwing.last_mut() {
            errors.add_param(param);
        }
    }

    /// Records what a call throws, of a callable of type `function`, given
    /// `given` for its parameters, in order, and whose callee is the
    /// binding `callee`, if it is a name. Returns whether it can throw
    /// anything.
    pub(crate) fn call_throws(
        &mut self,
        function: &crate::ty::FnTy,
        given: &[GivenArg],
        callee: Option<BindingId>,
    ) -> bool {
        match &function.throws {
            Some(throws) => {
                self.throws(&throws.errors);
                self.throws_captured(throws);
                for param in &throws.params {
                    match given.get(*param) {
                        Some(GivenArg::Param(binding)) => self.throws_param(*binding),
                        Some(GivenArg::Value(ty)) => self.throws_of_value(ty),
                        _ => self.throws_anything(),
                    }
                }
                throws.errors != Ty::Never || throws.calls_parameter()
            }
            // A callable parameter whose type does not say throws what its
            // argument throws; any other callable that does not say can
            // throw anything.
            None => {
                match callee.filter(|binding| self.is_callable_param(*binding)) {
                    Some(binding) => self.throws_param(binding),
                    None => self.throws_anything(),
                }
                true
            }
        }
    }

    /// Whether `binding` is a parameter of a callable being checked, or the
    /// state of a call-only one.
    pub(crate) fn is_callable_param(&self, binding: BindingId) -> bool {
        self.scopes
            .scopes
            .iter()
            .rev()
            .any(|scope| scope.params.iter().any(|(param, _)| *param == binding))
    }

    /// A closure can be called before it leaves the function that made
    /// it. Its captured arguments then still belong to a surrounding
    /// callable. Binding numbers are local to one checker, so only the
    /// places of the declarations travel with the type.
    fn throws_captured(&mut self, throws: &Throws) {
        for span in &throws.captured {
            let binding = self
                .scopes
                .scopes
                .iter()
                .rev()
                .flat_map(|scope| &scope.params)
                .map(|(binding, _)| *binding)
                .find(|binding| {
                    binding.0 < self.scopes.bindings.len()
                        && self.scopes.bindings[binding.0].name_span == *span
                });
            match binding {
                Some(binding) => self.throws_param(binding),
                None => self.throws_anything(),
            }
        }
    }

    /// Fix the errors of callbacks captured in the result at the call
    /// that supplies them. Making the result does not call them.
    pub(crate) fn call_result(&self, function: &crate::ty::FnTy, given: &[GivenArg]) -> Ty {
        let Some(outer) = function.throws.as_ref().filter(|t| !t.returned.is_empty()) else {
            return function.result.clone();
        };
        function.result.bind_captures(&|inner| {
            if inner.captured.is_empty() {
                return inner.clone();
            }
            let mut errors = vec![inner.errors.clone()];
            let mut captured = Vec::new();
            let mut remember = |at| {
                if !captured.contains(&at) {
                    captured.push(at);
                }
            };
            for span in &inner.captured {
                let Some((_, index)) = outer.returned.iter().find(|(at, _)| at == span) else {
                    remember(*span);
                    continue;
                };
                let ty = match given.get(*index) {
                    Some(GivenArg::Value(ty)) => Some(ty),
                    Some(GivenArg::Param(binding)) => {
                        let param = &self.scopes.bindings[binding.0];
                        if matches!(param.current.ty.unfold(), Ty::Function(f) if f.throws.is_none()) {
                            remember(param.name_span);
                            continue;
                        }
                        Some(&param.current.ty)
                    }
                    _ => None,
                };
                if let Some(Ty::Function(callback)) = ty.map(Ty::unfold)
                    && let Some(known) = &callback.throws
                    && known.params.is_empty()
                {
                    errors.push(known.errors.clone());
                    for &at in &known.captured {
                        remember(at);
                    }
                } else if let Some(any) = self.error_ty() {
                    errors.push(any);
                }
            }
            Arc::new(Throws {
                errors: Ty::union(errors),
                captured: captured.into(),
                params: inner.params.clone(),
                returned: inner.returned.clone(),
            })
        })
    }

    /// Records that the code being checked calls a value of type `ty`,
    /// which was given to a callable parameter.
    fn throws_of_value(&mut self, ty: &Ty) {
        match ty.unfold() {
            Ty::Function(function) => match &function.throws {
                Some(throws) => {
                    self.throws(&throws.errors);
                    self.throws_captured(throws);
                    // What it throws through its own callable parameters is
                    // what their arguments throw, which are not known here.
                    if !throws.params.is_empty() {
                        self.throws_anything();
                    }
                }
                None => self.throws_anything(),
            },
            Ty::Never | Ty::Error => {}
            _ => self.throws_anything(),
        }
    }

    /// Adds `errors`, gathered apart, to those of the code being checked.
    pub(crate) fn merge_errors(&mut self, errors: Errors) {
        self.throws(&errors.ty);
        self.merge_ordered(&errors);
        for param in errors.params {
            self.throws_param(param);
        }
    }

    /// Carries ordered steps out of code checked apart, including across
    /// a `try`.
    fn merge_ordered(&mut self, errors: &Errors) {
        if let Some(outer) = self.throwing.last_mut() {
            if let Some(at) = errors.ordered {
                outer.ordered.get_or_insert(at);
            }
            outer.steps += errors.steps;
        }
    }

    /// Records that the code being checked does something ordered at
    /// `at`, unless it did before, which is a step.
    pub(crate) fn ordered_at(&mut self, at: Span) {
        if let Some(errors) = self.throwing.last_mut() {
            errors.ordered.get_or_insert(at);
            errors.steps += 1;
        }
    }

    /// Records whether a call at `span` of a callable of type `function`,
    /// given `given` for its parameters, in order, is ordered: whether
    /// anything it runs can be. What it runs is its callable, unless that
    /// is a call-only parameter, `call_only`, whose argument its callers
    /// give, and so are its callers' to count; and the callables given to
    /// the call-only parameters it calls, which run in place. A callable
    /// given to an `escaping` parameter is stored, not run by the call, so
    /// it does not count: a definition that calls its `escaping` parameter
    /// is doing something ordered itself, if the parameter's type is.
    ///
    /// Returns whether the call is lowered as a step: if it is ordered, and
    /// if it is ordered when its callers give something ordered, as a call
    /// of a call-only parameter whose type is ordered is. Code is lowered
    /// once for every caller. See [`crate::steps`].
    pub(crate) fn call_ordered(
        &mut self,
        function: &crate::ty::FnTy,
        given: &[GivenArg],
        call_only: bool,
        span: Span,
    ) -> bool {
        if function.ordered {
            if call_only {
                self.maybe_ordered();
            } else {
                self.ordered_at(span);
            }
            if self.recorder.is_some() {
                use crate::facts::EvaluationKind;
                self.note_ordered_call(
                    span,
                    if call_only {
                        EvaluationKind::ForwardedCallback
                    } else {
                        EvaluationKind::Ordered
                    },
                );
            }
            return true;
        }
        let runs = |index: usize| {
            function
                .throws
                .as_ref()
                .is_none_or(|throws| throws.params.contains(&index))
        };
        // The caller determines the order of a forwarded call-only
        // parameter. Any other ordered argument makes this call ordered.
        let mut maybe = false;
        let given_ordered =
            function
                .params
                .iter()
                .zip(given)
                .enumerate()
                .any(|(index, (param, given))| {
                    if !param.call_only() || !runs(index) || !self.ordered_argument(given) {
                        return false;
                    }
                    if let GivenArg::Param(binding) = given
                        && self.scopes.bindings[binding.0].call_only.is_some()
                    {
                        maybe = true;
                        return false;
                    }
                    true
                });
        if given_ordered {
            self.ordered_at(span);
        } else if maybe {
            self.maybe_ordered();
        }
        if self.recorder.is_some() && (given_ordered || maybe) {
            use crate::facts::EvaluationKind;
            self.note_ordered_call(
                span,
                if given_ordered {
                    EvaluationKind::OrderedCallback
                } else {
                    EvaluationKind::ForwardedCallback
                },
            );
        }
        given_ordered || maybe
    }

    /// Use the same ordering rule to select and schedule an implementation.
    /// Two ordered callbacks can still form a union, for example if they
    /// use different parameter names.
    pub(super) fn ordered_argument(&self, given: &GivenArg) -> bool {
        let ty = match given {
            GivenArg::Value(ty) => ty,
            GivenArg::Param(id) => &self.scopes.bindings[id.0].current.ty,
            GivenArg::Nothing => return false,
        };
        ty.test_members()
            .iter()
            .any(|ty| matches!(ty, Ty::Function(f) if f.ordered))
    }

    /// Whether the callable `spec` describes is ordered, given that its
    /// body does something ordered first at `at`, if it does. A definition
    /// is ordered only if it is written with `->`: one that is not, whose
    /// body is ordered, is reported, with the fix. A lambda is ordered if
    /// its body is, unless it is given where a callable written `:` is
    /// wanted, which is reported.
    pub(crate) fn body_ordered(
        &mut self,
        spec: &crate::function::FunctionSpec,
        at: Option<Span>,
    ) -> bool {
        let Some(at) = at.filter(|_| !spec.ordered) else {
            return spec.ordered;
        };
        // The body of a definition of a kind is checked as a callable of
        // its own, and reported as the definition.
        let def = spec.def.or_else(|| {
            self.kinded_body
                .filter(|(body, _)| *body == spec.span)
                .map(|(_, def)| def)
        });
        let Some(def) = def else {
            // An argument given to a thunk, or a block after a call that
            // takes no parameters, is wrapped: no lambda is written.
            if let Some(expected) = &spec.expected
                && expected.thunk
                && spec.params.is_none()
            {
                self.report(
                    Diagnostic::error(
                        format!(
                            "this is ordered, but it is given to a `{expected}` parameter, which takes only unordered code"
                        ),
                        at,
                    )
                    .with_label(spec.span, "this is not computed where it is written: it runs each time the thunk is called")
                    .with_help(format!(
                        "a parameter that takes ordered code is written `() -> {}`",
                        expected.result
                    )),
                );
                return false;
            }
            if spec
                .expected
                .as_ref()
                .is_some_and(|expected| !expected.ordered)
            {
                self.report(
                    Diagnostic::error(
                        "this is ordered, but the lambda it is in is given where an unordered callable is wanted",
                        at,
                    )
                    .with_label(spec.span, "this lambda is ordered because of it")
                    .with_note("a callable type written with `:` is unordered: when its code runs, and whether it runs, cannot be observed"),
                );
                return false;
            }
            return true;
        };
        // A definition of a kind whose body is unordered cannot be made
        // ordered: its kind forbids it.
        if let Some(kind) = self.defs[def.0].kind.clone()
            && !kind.ty.ordered
        {
            let shown = crate::expr::quoted(&kind.name);
            self.report(
                Diagnostic::error(
                    format!("this is ordered, but a definition of {shown} is unordered"),
                    at,
                )
                .with_label(
                    kind.param,
                    format!("{shown}'s body parameter is `{}`", kind.ty),
                )
                .with_note("unordered code cannot do anything ordered"),
            );
            return false;
        }
        let name = crate::expr::quoted(&self.def_name(def));
        let syntax = self.def_syntax(def);
        let mut diagnostic = Diagnostic::error(
            format!("this is ordered, but {name} is not declared ordered"),
            at,
        )
        .with_note("a definition is unordered unless it is declared with `->`, and unordered code cannot do anything ordered");
        if let Some(name_node) = syntax.name() {
            diagnostic = diagnostic.with_label(
                self.span(name_node.syntax()),
                format!("{name} is declared here, with no `->`"),
            );
        }
        // `->` in place of `:`, or after the parameters if no result's
        // type is written.
        let colon = syntax
            .syntax()
            .children_with_tokens()
            .filter_map(|element| element.into_token())
            .find(|token| token.kind() == gcsl2_syntax::SyntaxKind::Colon);
        let edit = match (colon, syntax.params(), syntax.throws()) {
            (Some(colon), ..) => Some((colon.text_range(), " ->")),
            (None, Some(params), None) => Some((
                gcsl2_diagnostics::TextRange::empty(params.syntax().text_range().end()),
                " ->",
            )),
            _ => None,
        };
        if let Some((range, text)) = edit {
            let file = self.scopes.bindings[self.defs[def.0].binding().0]
                .name_span
                .file;
            diagnostic = diagnostic.with_suggestion(
                format!("declare {name} ordered"),
                Span::new(file, range),
                text,
            );
        }
        self.report(diagnostic);
        false
    }

    /// Starts gathering the errors of a body of code of its own.
    pub(crate) fn begin_errors(&mut self) {
        self.throwing.push(Errors::none());
    }

    /// Stops gathering the errors of the body begun last, and gives them.
    pub(crate) fn end_errors(&mut self) -> Errors {
        self.throwing.pop().expect("errors are being gathered")
    }

    /// What a definition or lambda whose body threw `errors` throws: the
    /// members, and those of the parameters declared in `scope`,
    /// in order, that it calls. A call-only parameter of an outer
    /// callable runs in place. An escaping one can run much later.
    pub(crate) fn throws_of(&mut self, errors: &Errors, scope: usize) -> Arc<Throws> {
        let mut own = Vec::new();
        let mut captured = Vec::new();
        for param in &errors.params {
            match self.scopes.scopes[scope]
                .params
                .iter()
                .find(|(binding, _)| binding == param)
            {
                Some((_, index)) => {
                    if !own.contains(index) {
                        own.push(*index);
                    }
                }
                None => {
                    let binding = &self.scopes.bindings[param.0];
                    if binding.call_only.is_none()
                        && matches!(binding.current.ty.unfold(), Ty::Function(_))
                    {
                        captured.push(binding.name_span);
                    } else {
                        self.throws_param(*param);
                    }
                }
            }
        }
        Arc::new(Throws {
            errors: errors.ty.clone(),
            params: own,
            captured: captured.into(),
            returned: Box::default(),
        })
    }

    /// What a `throws` clause says, if one is written: `Some(None)` if it
    /// is not, and `None` if it is wrong, having reported it.
    pub(crate) fn throws_clause(
        &mut self,
        clause: Option<ThrowsClause>,
        report: bool,
    ) -> Option<Option<Arc<Throws>>> {
        let Some(clause) = clause else {
            return Some(None);
        };
        let written = clause.ty()?;
        let span = self.span(written.syntax());
        let outer = self.implicit_scope.replace(self.error_ty()?);
        let ty = self.type_expr(&written, report);
        self.implicit_scope = outer;
        let ty = ty?;
        let error = self.error_ty()?;
        if !ty.fits(&error) {
            if report {
                self.report(
                    Diagnostic::error(
                        format!("only members of `Error` are thrown, not `{ty}`"),
                        span,
                    )
                    .with_note("`throws` lists the errors a call can throw"),
                );
            }
            return None;
        }
        Some(Some(Arc::new(Throws::known(ty))))
    }

    /// Checks what a definition's body throws, `inferred`, against what it
    /// is written to throw, `written`, at `span`. Returns whether it fits.
    pub(crate) fn check_throws_claim(
        &mut self,
        inferred: &Throws,
        written: &Throws,
        span: Span,
    ) -> bool {
        match throws_claim_broken(inferred, written, span) {
            Some(diagnostic) => {
                self.report(diagnostic);
                false
            }
            None => true,
        }
    }

    // What can fail while the program runs.

    /// Whether node `kind`, about to be added to the current body, can fail
    /// once computed in full. Records the language's own errors its
    /// operation can throw.
    pub(crate) fn failing(&mut self, kind: &NodeKind) -> bool {
        let mut fails = kind.operands().any(|operand| self.builder.fails(operand));
        let own: Vec<&str> = match kind {
            &NodeKind::Arith(op, NumKind::Int, _, rhs) => match op {
                ArithOp::Div | ArithOp::FloorDiv | ArithOp::Rem
                    if !self.is_const(rhs, |value| *value != gcsl2_runtime::Int::from(0)) =>
                {
                    vec!["DivisionByZero"]
                }
                ArithOp::Pow
                    if !self.is_const(rhs, |value| *value >= gcsl2_runtime::Int::from(0)) =>
                {
                    vec!["NegativeExponent"]
                }
                _ => Vec::new(),
            },
            NodeKind::Arith(op, NumKind::Float, ..) => match op {
                ArithOp::Div | ArithOp::FloorDiv | ArithOp::Rem => {
                    vec!["DivisionByZero", "NotFinite"]
                }
                _ => vec!["NotFinite"],
            },
            &NodeKind::IntToFloat(value) if !self.is_const(value, |_| true) => vec!["NotFinite"],
            &NodeKind::Coerce(value, ref coercion)
                if coercion.converts_to_float(None) && !self.is_const(value, |_| true) =>
            {
                vec!["NotFinite"]
            }
            NodeKind::Index(..) => vec!["IndexOutOfRange"],
            NodeKind::Slice(..) => vec!["SliceOutOfRange"],
            NodeKind::CheckLength { .. } => vec!["PatternLength"],
            NodeKind::Lookup {
                optional: false, ..
            } => vec!["KeyNotFound"],
            // An object of pairs, whose keys follow `Equatable` if `by`.
            NodeKind::Gather { mode, by, .. } => {
                let mut own = Vec::new();
                if *mode == gcsl2_runtime::ir::GatherMode::Distinct {
                    own.push("DuplicateKey");
                }
                if by.is_some() {
                    self.throws_anything();
                    own.extend(["EqualityLoop", "InvalidArgument"]);
                }
                own
            }
            NodeKind::Object(object)
                if object
                    .dynamic
                    .iter()
                    .any(|dynamic| matches!(dynamic, Dynamic::Entry { .. })) =>
            {
                vec!["DuplicateKey"]
            }
            NodeKind::Fail(kind) => match kind {
                ErrorKind::WrongThis { .. } => vec!["WrongThis"],
                ErrorKind::DependsOnItself => vec!["DependsOnItself"],
                _ => Vec::new(),
            },
            // A comparison through `equalBy()`, which can throw what any
            // method can, and can lead back to a value of its own type.
            NodeKind::EqualBy { .. }
            | NodeKind::Contains { by: Some(_), .. }
            | NodeKind::KeyBy { .. } => {
                self.throws_anything();
                vec!["EqualityLoop", "InvalidArgument"]
            }
            // A debug form through a type's own `debugString()`, which can
            // throw what any method can.
            NodeKind::ShowBy { .. } => {
                fails = true;
                self.throws_anything();
                Vec::new()
            }
            _ => Vec::new(),
        };
        for name in own {
            fails = true;
            if let Some(member) = self.prelude_member(name) {
                self.throws(&member);
            }
        }
        // The slots it reads, other than through its operands.
        let read: Vec<SlotRef> = match kind {
            NodeKind::Load(slot) => vec![*slot],
            NodeKind::Object(object) => object
                .fields
                .iter()
                .filter_map(|source| match source {
                    gcsl2_runtime::ir::FieldSource::Slot(slot) => Some(*slot),
                    gcsl2_runtime::ir::FieldSource::Spread { .. } => None,
                })
                .chain(object.dynamic.iter().filter_map(|dynamic| match dynamic {
                    Dynamic::Entry { value, .. } => Some(*value),
                    Dynamic::Spread { .. } => None,
                }))
                .collect(),
            NodeKind::List(list) => list
                .items
                .iter()
                .filter_map(|source| match source {
                    ListSource::Slot(slot) => Some(*slot),
                    ListSource::Spread(_) => None,
                })
                .collect(),
            NodeKind::Call { args, .. } => args.iter().flatten().copied().collect(),
            NodeKind::CallInPlace { args, state, .. } => {
                args.iter().flatten().copied().chain([*state]).collect()
            }
            NodeKind::Loop(node) => node.initial.clone(),
            _ => Vec::new(),
        };
        for slot in read {
            fails |= self.slot_fails(slot);
        }
        // A definition checked alone is read through a global that holds a
        // function of it, which cannot fail.
        if let NodeKind::Global(global) = kind
            && !self.builder.is_external(*global)
        {
            fails |= self.global_fails(*global);
        }
        match kind {
            NodeKind::Loop(node) => fails |= self.body_fails(node.body).any,
            NodeKind::Try(node) => {
                fails |= self.body_fails(node.body).outer;
                if let Some(catch) = node.catch {
                    let catch = self.body_fails(catch);
                    fails |= catch.any || catch.outer;
                }
            }
            // Making a function computes nothing, nor does binding one, or
            // keeping it to its own fields: what it reads fails when it is
            // called.
            NodeKind::Closure { .. } | NodeKind::Bind(..) | NodeKind::KeepOwn(_) => fails = false,
            NodeKind::Throw(..) => fails = true,
            _ => {}
        }
        fails
    }

    /// Whether `node`, a node of the current body, is a constant for which
    /// `holds` holds, if it is an integer.
    fn is_const(
        &self,
        node: gcsl2_runtime::ir::NodeId,
        holds: impl Fn(&gcsl2_runtime::Int) -> bool,
    ) -> bool {
        match self.builder.kind(node) {
            NodeKind::Const(Value::Int(value)) => holds(value),
            NodeKind::Const(_) => true,
            _ => false,
        }
    }

    /// Whether code in the current body that reads `slot` can fail because
    /// of it: whether the slot can, and is in the same body, or in one
    /// around it of which the bodies in between are loops' bodies. A slot
    /// outside a `try`'s body, or a function's, holds a value made
    /// elsewhere; a `try` that reads one that can fail is marked, since its
    /// result may hold it.
    pub(crate) fn slot_fails(&mut self, slot: SlotRef) -> bool {
        // The common case: a slot of the body the code is in.
        if slot.up == 0 {
            return self
                .builder
                .slot_fails(self.builder.current_body(), slot.slot);
        }
        let open = self.builder.open_bodies();
        let target = open[open.len() - 1 - slot.up as usize];
        let fails = self.builder.slot_fails(target, slot.slot);
        self.read_fails(fails, slot.up as usize)
    }

    /// Whether code in the current body that reads `global`, a slot of
    /// another fragment's root, can fail because of it: as for a slot of
    /// the root of its own fragment, which is where a unit's top-level
    /// values were before each unit was a fragment.
    pub(crate) fn global_fails(&mut self, global: gcsl2_runtime::ir::GlobalId) -> bool {
        let (root, slot) = self.builder.global_slot(global);
        let fails = self.builder.slot_fails(root, slot);
        self.read_fails(fails, self.builder.depth() - 1)
    }

    /// Whether code in the current body that reads a slot `up` bodies out
    /// from it can fail because of it, if the slot can: see
    /// [`slot_fails`](Self::slot_fails).
    fn read_fails(&mut self, fails: bool, up: usize) -> bool {
        if !fails {
            return false;
        }
        if up == 0 {
            return true;
        }
        let open = self.builder.open_bodies().to_vec();
        for body in open[open.len() - up..].iter().rev() {
            match self.body_kind(*body) {
                Some(BodyKind::Loop) => {}
                Some(BodyKind::Try) => {
                    self.body_fails_mut(*body).outer = true;
                }
                None => return false,
            }
        }
        !open[open.len() - up..]
            .iter()
            .any(|body| self.body_kind(*body) == Some(BodyKind::Try))
    }

    /// What is known about the nodes of `body`.
    pub(crate) fn body_fails(&self, body: BodyId) -> BodyFails {
        self.body_fails
            .get(body.index())
            .copied()
            .unwrap_or_default()
    }

    /// What is known about the nodes of `body`, to change.
    fn body_fails_mut(&mut self, body: BodyId) -> &mut BodyFails {
        if self.body_fails.len() <= body.index() {
            self.body_fails
                .resize(body.index() + 1, BodyFails::default());
        }
        &mut self.body_fails[body.index()]
    }

    /// What `body` is, if it is not a function's.
    pub(crate) fn body_kind(&self, body: BodyId) -> Option<BodyKind> {
        self.body_kinds.get(body.index()).copied().flatten()
    }

    /// Records that `body` is of `kind`.
    pub(crate) fn set_body_kind(&mut self, body: BodyId, kind: BodyKind) {
        if self.body_kinds.len() <= body.index() {
            self.body_kinds.resize(body.index() + 1, None);
        }
        self.body_kinds[body.index()] = Some(kind);
    }

    /// Marks `node`, a call that was added, as one that can fail, if
    /// `fails`, as what its callee throws says.
    pub(crate) fn mark_fails(&mut self, node: gcsl2_runtime::ir::NodeId, fails: bool) {
        if fails {
            self.builder.set_fails(node, true);
            self.note_fails();
        }
    }

    /// Records that a node of the current body can fail.
    pub(crate) fn note_fails(&mut self) {
        let body = self.builder.current_body();
        self.body_fails_mut(body).any = true;
    }

    /// Forgets what is known about the bodies numbered from `count`, which
    /// checking on trial made and has undone.
    pub(crate) fn forget_bodies(&mut self, count: usize) {
        self.body_kinds.truncate(count);
        self.body_fails.truncate(count);
    }

    /// Only explicit failures and host answers need message dispatch.
    /// Check every linked part, including closures a host can call later.
    /// Tools still record all the facts found while checking the methods.
    pub(crate) fn needs_message(&self) -> bool {
        self.recorder.is_some()
            || self.builder.needs_message()
            || self
                .linked
                .values()
                .any(|(_, answer)| answer.computation.needs_message && answer.result.is_ok())
            || self
                .linked_units
                .values()
                .any(|(unit, _)| unit.needs_message)
    }

    /// Makes the body that gives an error's message, with `message()`,
    /// for a failure nothing catches: one whose one input is the error.
    pub(crate) fn message_body(&mut self) {
        let Some(error) = self.error_ty() else {
            return;
        };
        let Some((trait_def, ty)) = self.trait_member(&error, "message") else {
            return;
        };
        let span = self.prelude_span;
        let body = self.builder.begin_body(1);
        let input = crate::SlotAt::at(&self.builder, self.builder.depth(), self.builder.input(0));
        let object = crate::expr::Operand {
            node: self.load(input, span),
            ty: error,
            span,
        };
        let outer = self.method_callee.replace(span);
        let callee = self.trait_method_value(&object, "message", &trait_def, ty, span);
        self.method_callee = outer;
        let dispatch = self.take_dispatch(span);
        if let Some(callee) = callee {
            let call = self.call_value(callee, span, &[], None, None, dispatch, span);
            if let Some(node) = call.node {
                self.builder.set_entry(body, node);
                self.builder.set_message_body(body);
            }
        }
        self.builder.end_body();
    }

    // `throw`.

    /// `throw error`, or `throw "text"`, which throws `Error::Message{
    /// "text" }`, perhaps `from` a cause.
    pub(crate) fn throw_expr(&mut self, expr: &ThrowExpr) -> Typed {
        let span = self.span(expr.syntax());
        let value_expr = expr.value();
        let value = value_expr.as_ref().map_or(Typed::ERROR, |value| {
            let error = self.error_ty();
            match &error {
                Some(error) => self.expr_expecting(value, error),
                None => self.expr(value),
            }
        });
        let cause = expr
            .cause()
            .map(|cause| (self.span(cause.syntax()), self.expr(&cause)));
        let Some(error) = self.error_ty() else {
            self.report(Diagnostic::error(
                "`throw` needs the prelude's `Error`",
                span,
            ));
            return Typed::ERROR;
        };
        let value_span = value_expr
            .as_ref()
            .map_or(span, |value| self.span(value.syntax()));
        let thrown = self.thrown(value, &error, value_span);
        let cause = match cause {
            Some((cause_span, cause)) => {
                if cause.ty != Ty::Error && cause.ty != Ty::Never && !cause.ty.fits(&error) {
                    self.report(
                        Diagnostic::error(
                            format!(
                                "a cause is an error, a member of `Error`, not {}",
                                cause.ty.with_article()
                            ),
                            cause_span,
                        )
                        .with_note("`from` records the error this one was thrown from, as in `throw \"building {name}\" from err`"),
                    );
                    return Typed {
                        node: None,
                        ty: Ty::Never,
                    };
                }
                match cause.node {
                    Some(node) => Some(Some(node)),
                    None => Some(None),
                }
            }
            None => None,
        };
        let (Some(thrown), Some(cause)) =
            (thrown, cause.map_or(Some(None), |cause| cause.map(Some)))
        else {
            return Typed {
                node: None,
                ty: Ty::Never,
            };
        };
        Typed::new(self.add(NodeKind::Throw(thrown, cause), span), Ty::Never)
    }

    /// The node of the error `value`, written at `span`, throws, having
    /// recorded what it throws: a member of `Error`, or a string, which is
    /// made an `Error::Message`. `None` if it is wrong, having reported it.
    fn thrown(
        &mut self,
        value: Typed,
        error: &Ty,
        span: Span,
    ) -> Option<gcsl2_runtime::ir::NodeId> {
        if value.ty == Ty::Error {
            return None;
        }
        if value.ty == Ty::Never {
            return value.node;
        }
        if value.ty.fits(error) {
            let ty = value.ty.clone();
            self.report_implicit_conflicts(&ty, span);
            self.throws(&ty);
            return value.node;
        }
        if value.ty.fits(&Ty::String)
            && let Some(Ty::Named(message)) = self.prelude_member("Message")
        {
            let node = self.add(
                NodeKind::Mark(value.node?, Arc::new(self.runtime_mark(&message))),
                span,
            );
            self.throws(&Ty::Named(message));
            return Some(node);
        }
        self.report(
            Diagnostic::error(
                format!(
                    "only an error, a member of `Error`, can be thrown, not {}",
                    value.ty.with_article()
                ),
                span,
            )
            .with_primary_label(format!("this is {}", value.ty.with_article()))
            .with_help("throw a message, as in `throw \"no port set\"`, or a member of `Error`, as in `throw Error::NotFound{ path = path }`"),
        );
        None
    }

    /// `abort reason`, stopping the evaluation with a string or an error.
    pub(crate) fn abort_expr(&mut self, expr: &AbortExpr) -> Typed {
        let Some(reason) = expr.reason() else {
            return Typed::ERROR;
        };
        let span = self.span(expr.syntax());
        let at = self.span(reason.syntax());
        let reason_ty = Ty::union([Ty::String, self.error_ty().unwrap_or(Ty::Never)]);
        let reason = self.expr_expecting(&reason, &reason_ty);
        if reason.ty != Ty::Error && !reason.ty.fits(&reason_ty) {
            self.report(
                Diagnostic::error(
                    format!(
                        "`abort` needs a string or an error, not {}",
                        reason.ty.with_article()
                    ),
                    at,
                )
                .with_primary_label(format!("this is {}", reason.ty.with_article()))
                .with_help(
                    "write a message, as in `abort \"no targets set\"`, or a member of `Error`",
                ),
            );
            return Typed {
                node: None,
                ty: Ty::Never,
            };
        }
        self.report_implicit_conflicts(&reason.ty, at);
        Typed {
            node: reason
                .node
                .map(|node| self.add(NodeKind::Abort(node), span)),
            ty: Ty::Never,
        }
    }

    // `try` and `catch`.

    /// `try value`, with a `catch` or without.
    pub(crate) fn try_expr(&mut self, expr: &TryExpr) -> Typed {
        let span = self.span(expr.syntax());
        let Some(error) = self.error_ty() else {
            self.report(Diagnostic::error("`try` needs the prelude's `Error`", span));
            return Typed::ERROR;
        };
        let body_expr = expr.body();
        let mark = self.steps_mark();
        // Each side's steps run before it gives its value.
        let (body, value, errors) = self.isolated(0, BodyKind::Try, true, |this| {
            this.lazily(false, span, |this| {
                body_expr
                    .as_ref()
                    .map_or(Typed::ERROR, |body| this.expr(body))
            })
        });
        // What it catches: the errors of the code in it, or any, if they
        // are not known.
        let caught = if errors.params.is_empty() {
            errors.ty.clone()
        } else {
            error.clone()
        };
        self.report_implicit_conflicts(&caught, span);
        // A call that gives `Never` can still forward the failure of an
        // escaping callable it was given. Keep the existing exemption
        // for `Never`, except where the checked body ends in an explicit
        // abort rather than relying on a callee.
        if caught == Ty::Never
            && value.ty != Ty::Error
            && (value.ty.unfold() != &Ty::Never
                || value.node.is_some_and(|node| self.ends_in_abort(node)))
        {
            let at = expr
                .try_token()
                .map_or(span, |token| Span::new(self.file, token.text_range()));
            let mut diagnostic =
                Diagnostic::warning("this `try` is around code that cannot fail", at);
            if let Some(gcsl2_syntax::ast::Expr::Name(name)) =
                body_expr.as_ref().map(crate::function::unparenthesized)
                && let Some(read) = self.read_of(&name)
            {
                let binding = &self.scopes.bindings[read.binding.0];
                diagnostic = diagnostic
                    .with_label(binding.name_span, format!("`{}` is declared here", binding.name))
                    .with_note("reading a name cannot catch a failure in the code that gave it its value")
                    .with_help("put `try` around that code, or move it into a function and put `try` around the call");
            } else if expr.catch().is_some() {
                diagnostic =
                    diagnostic.with_note("nothing in it can throw, so its `catch` never runs");
            } else {
                diagnostic = diagnostic
                    .with_note("nothing in it can throw, so it always gives the original value");
            }
            // It still waits for the ordered calls in it, which changes
            // only when a host is given the calls after it.
            if errors.steps > 0 {
                diagnostic = diagnostic.with_note(
                    "it does wait for the ordered calls in it to finish before the code after it goes on, but no result depends on that",
                );
            }
            self.report(diagnostic);
        }
        let catch_clause = expr.catch();
        let (catch, ty) = match &catch_clause {
            None => (None, Ty::union([value.ty.clone(), caught.clone()])),
            Some(clause) if clause.has_arms() => {
                let (catch, typed, errors) = self.isolated(1, BodyKind::Try, false, |this| {
                    this.lazily(false, span, |this| this.catch_arms(clause, &caught, span))
                });
                self.catch_throws(errors);
                let ty = Ty::union([value.ty.clone(), typed.ty.clone()]);
                (typed.node.map(|_| catch), ty)
            }
            Some(clause) => {
                let fallback = clause.value();
                let (catch, typed, errors) = self.isolated(1, BodyKind::Try, false, |this| {
                    this.lazily(false, span, |this| {
                        fallback
                            .as_ref()
                            .map_or(Typed::ERROR, |value| this.expr(value))
                    })
                });
                self.catch_throws(errors);
                let ty = Ty::union([value.ty.clone(), typed.ty.clone()]);
                (typed.node.map(|_| catch), ty)
            }
        };
        // What its `catch` throws, it throws.
        self.report_implicit_conflicts(&ty, span);
        let catch_ok = catch_clause.is_none() || catch.is_some();
        let (Some(_), true) = (value.node, catch_ok) else {
            return Typed { node: None, ty };
        };
        let node = self.add(NodeKind::Try(Box::new(TryNode { body, catch })), span);
        if self.recorder.is_some() {
            self.note_try_evaluation(
                expr,
                &value.ty,
                caught != Ty::Never,
                self.stepped_since(mark),
            );
        }
        // A `try` with ordered code in it runs where it is written.
        self.step_if_stepped(mark, Typed::new(node, ty), span)
    }

    /// Adds `errors`, what a `catch` throws, to those of the code around
    /// it. Its ordered steps were added where it was checked.
    fn catch_throws(&mut self, errors: Errors) {
        self.throws(&errors.ty);
        for param in errors.params {
            self.throws_param(param);
        }
    }

    /// Whether the body's result explicitly aborts along every branch.
    /// Used only to refine the warning about an unnecessary `try`.
    fn ends_in_abort(&self, node: gcsl2_runtime::ir::NodeId) -> bool {
        match self.builder.kind(node) {
            NodeKind::Abort(_) => true,
            NodeKind::Guarded(nodes) => nodes.last().is_some_and(|node| self.ends_in_abort(*node)),
            NodeKind::If { branches, .. } => branches.iter().all(|node| self.ends_in_abort(*node)),
            NodeKind::Match { arms, .. } => {
                !arms.is_empty() && arms.iter().all(|node| self.ends_in_abort(*node))
            }
            _ => false,
        }
    }

    /// Checks `check` as the entry of a body of its own of `kind`, with
    /// `inputs` inputs, in a scope of its own: it can read the bindings
    /// around it, but not change them, and cannot leave the code around it
    /// with `return`, `break` or `continue`. Gives the body, its value and
    /// the errors it can throw, which the code around it does not. A
    /// `try`'s body `catches` them.
    pub(crate) fn isolated(
        &mut self,
        inputs: usize,
        kind: BodyKind,
        catches: bool,
        check: impl FnOnce(&mut Self) -> Typed,
    ) -> (BodyId, Typed, Errors) {
        let body = self.builder.begin_body(inputs);
        self.set_body_kind(body, kind);
        self.scopes.push();
        let scope = self.scopes.scopes.len() - 1;
        self.callables
            .push(crate::function::Callable::barrier(scope, catches));
        let loops = std::mem::take(&mut self.flow.loops);
        let trying = std::mem::replace(&mut self.trying, true);
        let diverging = std::mem::take(&mut self.flow.diverging);
        let control = std::mem::take(&mut self.flow.control);
        let narrowings = self.flow.narrowings.len();
        self.begin_errors();
        let typed = check(self);
        let errors = self.end_errors();
        // It runs where it is written, as part of the code around it.
        self.merge_ordered(&errors);
        self.flow.narrowings.truncate(narrowings);
        self.flow.control = control;
        self.flow.diverging = diverging;
        self.trying = trying;
        self.flow.loops = loops;
        self.callables.pop();
        self.pop_scope();
        if let Some(node) = typed.node {
            self.builder.set_entry(body, node);
        }
        self.builder.end_body();
        (body, typed, errors)
    }

    /// The arms of `catch err { … }`, in the `catch`'s body, whose input is
    /// the error, of type `caught`.
    fn catch_arms(
        &mut self,
        clause: &gcsl2_syntax::ast::CatchClause,
        caught: &Ty,
        span: Span,
    ) -> Typed {
        let depth = self.builder.depth();
        let input = crate::SlotAt::at(&self.builder, depth, self.builder.input(0));
        let name = clause.name();
        let name_span = name.as_ref().map_or(span, |name| self.span(name.syntax()));
        let text: Arc<str> = name
            .as_ref()
            .and_then(gcsl2_syntax::ast::Name::text)
            .map_or_else(|| "err".into(), Arc::from);
        if self.recorder.is_some() {
            let inside = self.inside_braces(clause.syntax());
            self.note_scope(inside, false);
        }
        self.declare_local(text, name_span, Some(input), caught.clone());
        let binding = BindingId(self.scopes.bindings.len() - 1);
        let info = &mut self.scopes.bindings[binding.0];
        // The name is part of the syntax: it need not be used.
        info.read = true;
        let read = crate::flow::Read::of(&info.current, binding, caught.clone());
        let subject = crate::control::Subject {
            slot: Some(input),
            ty: caught.clone(),
            name: Some(read),
            span: name_span,
            what: "catch",
        };
        self.match_on(&subject, &clause.arms().collect::<Vec<_>>(), false, span)
    }
}

/// The error that a definition whose body throws `inferred` throws more
/// than it is `written` to, at `span`, if it does.
pub(crate) fn throws_claim_broken(
    inferred: &Throws,
    written: &Throws,
    span: Span,
) -> Option<Diagnostic> {
    let outside = inferred.errors.subtract(&written.errors);
    if outside == Ty::Never || inferred.errors.fits(&written.errors) {
        return None;
    }
    Some(
        Diagnostic::error(format!("this definition can also throw `{outside}`"), span)
            .with_primary_label(format!("it is written to throw `{}`", written.errors))
            .with_help(format!(
                "add `{outside}` to what it is written to throw, or catch it in the body"
            )),
    )
}

/// The names of the members of `Error` for the language's own failures,
/// which the prelude declares.
pub(crate) const LANGUAGE_MEMBERS: &[&str] = &[
    "Message",
    "IndexOutOfRange",
    "SliceOutOfRange",
    "DivisionByZero",
    "NegativeExponent",
    "NotFinite",
    "PatternLength",
    "DuplicateKey",
    "WrongThis",
    "DependsOnItself",
    "Assertion",
    "EqualityLoop",
    "InvalidArgument",
    "KeyNotFound",
];
