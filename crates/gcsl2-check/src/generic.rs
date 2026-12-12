//! Lambdas checked at each call.
//!
//! A lambda's parameter takes its type from where the lambda is given,
//! otherwise from its first use. When neither decides it, as in
//! `(a, b) => a + b`, where `+` works on numbers, strings and lists, the
//! lambda is checked at each call, with the types of that call's
//! arguments. So `add(1, 2)` and `add("a", "b")` both work, and
//! `add(1, "b")` is reported at the call.
//!
//! # Instances
//!
//! Such a lambda is checked once where it is made, with the types of those
//! parameters unknown, which reports the mistakes in its body that do not
//! depend on them. Its type is [`Ty::Lambda`], which names the lambda.
//! Each call, and each place it is given where a callable type is written,
//! checks it again with the parameters' types that call gives: an
//! instance, with a body of the program of its own. An instance is checked
//! as if where the lambda is made: with the names, values and narrowings
//! there, and in the body of the program the lambda is made in, which may
//! have ended by then. Instances are kept by the types they were checked
//! with, so a lambda called many times with the same types is checked once
//! for them, and lambdas that call lambdas are checked once for each set of
//! types, not once for each path to them.
//!
//! # Values
//!
//! The lambda's value is a function whose body stands for the lambda and
//! never runs. It captures what any of its instances reads. A call runs
//! the instance for its types, with that value's captures: see
//! [`NodeKind::Specialize`]. So a value of the lambda can be stored, given
//! and returned like any other, and its type says which lambda it is, so
//! that wherever it is called, the instance can be found.
//!
//! A [`Ty::Lambda`] fits only itself. A value of it can be held, called,
//! and given where a callable type is written, which checks an instance
//! for that type, but not given where any value can be, such as to `Any`:
//! its value could not be called there.
//!
//! The same machinery suits definitions with type parameters, which are
//! checked for each call's types too: an instance cache keyed by types, a
//! snapshot of what a body sees where it is written, and a value that
//! holds the captures of every instance.

use std::collections::HashMap;
use std::sync::Arc;

use gcsl2_diagnostics::{Diagnostic, Span, TextRange};
use gcsl2_runtime::ir::{BodyId, CallShape, NodeKind, ParamShape, SlotRef};
use gcsl2_syntax::ast::{Arg, BlockExpr, Expr, ParamList, Pattern};

use crate::block::{BindingId, Scope, Version};
use crate::control::LoopContext;
use crate::expr::quoted;
use crate::flow::Narrowing;
use crate::function::{
    BodySyntax, Callable, FunctionSpec, Given, Spreading, StateArg, is_call_only,
};
use crate::ty::{FnTy, LambdaTy, ParamTy};
use crate::{Checker, SlotAt, Ty, Typed};

/// How the error about an instance that is wrong begins, which tells it
/// apart from what is wrong in the instance's body.
const BODY_OF: &str = "the body of ";

/// How many instances a lambda can have before it is reported.
const MAX_INSTANCES: usize = 32;

/// How many instances can be checked one inside another, each called from
/// the one before, before it is reported. Checking recurses on the
/// thread's stack, and an instance takes several times the stack a
/// definition checked before its declaration does, so the two share a
/// budget: see [`Checker::nesting`].
pub(crate) const MAX_NESTED_INSTANCES: usize = 16;

/// Which lambda checked at each call: where it is written, and the body of
/// the program it is made in.
pub(crate) type LambdaId = (TextRange, BodyId);

/// A lambda checked at each call.
pub(crate) struct Generic {
    params: Option<ParamList>,
    body: BodySyntax,
    span: Span,
    /// Its parameters: names, defaults and `...rest`, with the types of
    /// those that have one. The others' types are `Error` here.
    param_tys: Vec<ParamTy>,
    /// Which parameters each call decides the type of.
    undecided: Vec<bool>,
    /// Whether checking it where it is made found a mistake: then it is not
    /// checked again.
    failed: bool,
    /// What its body sees where it is made.
    context: Context,
    /// The body that stands for it.
    lambda: BodyId,
    /// Its instances, with the number of bodies there were when each was
    /// begun.
    instances: Vec<(Key, Instance, usize)>,
    /// Whether it has been reported for having too many instances.
    too_many: bool,
}

/// What a lambda's body sees where the lambda is made, to check an
/// instance as if there.
struct Context {
    scopes: Vec<Scope>,
    /// The values the bindings it can name have there.
    versions: Vec<(BindingId, Version)>,
    narrowings: Vec<Narrowing>,
    callables: Vec<Callable>,
    /// The bodies of the program open there, outermost first.
    open: Vec<BodyId>,
}

/// The types an instance is checked with.
#[derive(Clone, PartialEq, Eq)]
struct Key {
    /// Each parameter's type, and whether it is a callable that can only
    /// be called.
    params: Vec<(Ty, bool)>,
    /// Whether it is given where a callable that gives `{}` is expected,
    /// so that its last value is not used.
    gives_nothing: bool,
}

/// An instance of a lambda.
enum Instance {
    /// Being checked: a call of it from inside itself cannot be checked.
    Checking,
    /// Checked: its body and type.
    Done(BodyId, Arc<FnTy>),
    /// Wrong: where, and what is wrong.
    Failed(Vec<(Span, String)>),
}

/// What checking an instance gave.
enum Checked {
    Done(BodyId, Arc<FnTy>),
    /// Wrong, and not reported yet: where, and what is wrong.
    Failed(Vec<(Span, String)>),
    /// Wrong, and reported already, or because something it was given is.
    Reported,
}

impl Checker<'_> {
    /// Whether a lambda with these parameters, whose types are written in
    /// `params`, `inferred` from their first uses, or given by `expected`,
    /// is checked at each call: whether one of them has no type yet. A
    /// lambda checked on trial, or inside one that is, takes `Any` for it
    /// instead, as does one that runs in place.
    pub(crate) fn undecided_params(
        &self,
        params: Option<&ParamList>,
        expected: Option<&Arc<FnTy>>,
        inferred: &[Option<Ty>],
        in_place: bool,
    ) -> Option<Vec<bool>> {
        if expected.is_some() || in_place || self.probe.is_some() {
            return None;
        }
        let undecided: Vec<bool> = params?
            .params()
            .enumerate()
            .map(|(index, param)| {
                param.ty().is_none()
                    && param.default().is_none()
                    && inferred.get(index).cloned().flatten().is_none()
            })
            .collect();
        undecided.contains(&true).then_some(undecided)
    }

    /// A lambda with `params` and `body`, at `span`, some of whose
    /// parameters each call gives a type: `undecided` says which. The
    /// others' types are written, or `inferred` from their first uses.
    pub(crate) fn generic_lambda(
        &mut self,
        params: Option<ParamList>,
        body: BodySyntax,
        span: Span,
        inferred: Vec<Option<Ty>>,
        undecided: Vec<bool>,
    ) -> Typed {
        let context = self.context_here();
        // Checked once with the undecided parameters' types unknown, which
        // finds the mistakes that do not depend on them, and accepts what
        // does.
        let errors = self.diagnostics.error_count();
        let spec = FunctionSpec {
            params: params.clone(),
            expected: None,
            result: None,
            ordered: false,
            body: body.clone(),
            def: None,
            inferred,
            probing: true,
            method: None,
            receiver: None,
            static_fn: false,
            carried: Vec::new(),
            type_params: None,
            throws: None,
            span,
        };
        let (checked, _, _) = self.function(spec);
        let failed = self.diagnostics.error_count() > errors;
        let prototype = match checked {
            Ok((_, ty)) | Err(Some(ty)) => ty,
            Err(None) => return Typed::ERROR,
        };
        let param_tys = prototype.params.clone();

        let shape = CallShape {
            params: param_tys
                .iter()
                .map(|param| ParamShape {
                    default: param.default,
                    rest: param.rest,
                    escaping: false,
                    call_only: false,
                })
                .collect(),
            ordered: false,
        };
        let lambda = self.builder.begin_body(0);
        self.builder.end_body();
        self.builder.set_shape(lambda, Arc::new(shape.clone()));
        self.record_signature(lambda, &prototype);
        let id = (span.range, self.builder.current_body());
        let ty = LambdaTy {
            id,
            shown: shown(params.as_ref(), &param_tys, &undecided).into(),
            shape: Arc::new(shape),
        };
        self.generic_log.push((lambda.index(), id));
        self.generics.insert(
            id,
            Generic {
                params,
                body,
                span,
                param_tys,
                undecided,
                failed,
                context,
                lambda,
                instances: Vec::new(),
                too_many: false,
            },
        );
        let node = self.add(
            NodeKind::Closure {
                body: lambda,
                up: 0,
                name: "lambda".into(),
                this: None,
            },
            span,
        );
        Typed::new(node, Ty::Lambda(Arc::new(ty)))
    }

    /// How deep checking is nested, in definitions checked before their
    /// declarations, each instance counting as several.
    pub(crate) fn nesting(&self) -> usize {
        const INSTANCE: usize = crate::function::MAX_NESTED_DEFINITIONS / MAX_NESTED_INSTANCES;
        self.on_demand.len() + INSTANCE * self.instances_checking
    }

    /// What a lambda made here sees.
    fn context_here(&self) -> Context {
        let scopes = self.scopes.scopes.clone();
        let versions = scopes
            .iter()
            .flat_map(|scope| scope.names.values())
            .map(|id| (*id, self.scopes.bindings[id.0].current.clone()))
            .collect();
        Context {
            scopes,
            versions,
            narrowings: self.flow.narrowings.clone(),
            callables: self.callables.clone(),
            open: self.builder.open_bodies().to_vec(),
        }
    }

    /// Forgets the lambdas and instances whose bodies were begun after
    /// there were `bodies` bodies: checking went back to before them.
    ///
    /// Each is logged as it is made, with the number of its body, and
    /// those numbers only grow until checking goes back, so the ones to
    /// forget are the end of the log.
    pub(crate) fn restore_generics(&mut self, bodies: usize) {
        while let Some(&(body, id)) = self.generic_log.last() {
            if body < bodies {
                break;
            }
            self.generic_log.pop();
            let Some(generic) = self.generics.get_mut(&id) else {
                continue;
            };
            if generic.lambda.index() >= bodies {
                self.generics.remove(&id);
            } else {
                generic.instances.retain(|(_, _, made)| *made < bodies);
            }
        }
    }

    /// A call, at `span`, of `callee`, the lambda `lambda`, with `args` and
    /// the block after them, `trailing`. `site` is the call written, if it
    /// is recorded for tools.
    pub(crate) fn call_lambda(
        &mut self,
        lambda: &Arc<LambdaTy>,
        callee: Typed,
        args: &[Arg],
        trailing: Option<&BlockExpr>,
        site: Option<&gcsl2_syntax::ast::CallExpr>,
        span: Span,
    ) -> Typed {
        let Some(generic) = self.generics.get(&lambda.id) else {
            return self.lambda_args_unchecked(args, trailing);
        };
        if generic.failed {
            return self.lambda_args_unchecked(args, trailing);
        }
        let undecided = generic.undecided.clone();
        // Matched as a function whose undecided parameters take anything.
        let function = FnTy {
            type_params: Vec::new(),
            params: generic
                .param_tys
                .iter()
                .zip(&undecided)
                .map(|(param, undecided)| ParamTy {
                    ty: if *undecided {
                        Ty::Any
                    } else {
                        param.ty.clone()
                    },
                    ..param.clone()
                })
                .collect(),
            result: Ty::Any,
            ordered: false,
            throws: None,
            thunk: false,
        };
        let mut spreads: HashMap<TextRange, Spreading> = self.spreads(args);
        let matched = self.match_args(
            &function.params,
            crate::function::ArgumentTarget::Function(&lambda.shown),
            args,
            trailing,
            &spreads,
            span,
        );
        if let Some(call) = site {
            let declared = Arc::new(function.clone());
            self.note_call_site(call, &declared, undecided.clone(), &matched, span);
        }
        let Some(given) = matched.given() else {
            for arg in args {
                if !matches!(arg, Arg::Spread(_)) {
                    self.arg_value(arg, None);
                }
            }
            return Typed::ERROR;
        };
        let mut ok = callee.node.is_some();
        let mut slots: Vec<Option<SlotAt>> = Vec::with_capacity(given.len());
        let mut omitted: Vec<bool> = Vec::with_capacity(given.len());
        let mut types: Vec<Ty> = Vec::with_capacity(given.len());
        for ((param, given), undecided) in function.params.iter().zip(given).zip(&undecided) {
            if *undecided {
                let (slot, ty) = self.give_undecided(param, given, &mut spreads);
                ok &= slot.is_some() && ty != Ty::Error;
                slots.push(slot);
                omitted.push(false);
                // An instance is checked for widened types, so that calls
                // with different literals share one.
                types.push(ty.widen());
            } else {
                let mut state = StateArg::Unchanged;
                let (slot, fine, left_out) =
                    self.give(param, given, &mut spreads, false, &mut state);
                ok &= fine;
                slots.push(slot);
                omitted.push(left_out);
                types.push(param.ty.clone());
            }
        }
        if !ok {
            return Typed::ERROR;
        }
        let key = Key {
            params: types.iter().map(|ty| (ty.clone(), false)).collect(),
            gives_nothing: false,
        };
        let (body, ty) = match self.instance(&lambda.id, key, span) {
            Checked::Done(body, ty) => {
                if site.is_some() {
                    self.note_instantiated(span, &ty);
                }
                (body, ty)
            }
            Checked::Failed(problems) => {
                let names: Vec<String> = undecided
                    .iter()
                    .zip(&function.params)
                    .zip(&types)
                    .filter(|((undecided, _), _)| **undecided)
                    .map(|((_, param), ty)| match &param.name {
                        Some(name) => format!("{} is `{ty}`", quoted(name)),
                        None => format!("a parameter is `{ty}`"),
                    })
                    .collect();
                let diagnostic = Diagnostic::error(
                    format!(
                        "{BODY_OF}{} does not work with these arguments",
                        lambda_name(&lambda.shown)
                    ),
                    span,
                )
                .with_note(format!("here {}", join(&names)));
                self.report_instance(diagnostic, &problems, lambda);
                return Typed::ERROR;
            }
            Checked::Reported => return Typed::ERROR,
        };
        let callee = callee.node.expect("checked above");
        let function = self.add(
            NodeKind::Specialize {
                function: callee,
                body,
            },
            span,
        );
        let args: Vec<Option<SlotRef>> = slots
            .into_iter()
            .zip(omitted)
            .map(|(slot, left_out)| {
                if left_out {
                    None
                } else {
                    Some(self.slot_ref(slot.expect("an argument that is right has a slot")))
                }
            })
            .collect();
        let throws = self.call_throws(&ty, &[], None);
        let stepped = self.call_ordered(&ty, &[], false, span);
        let node = self.add(
            NodeKind::Call {
                callee: function,
                args,
            },
            span,
        );
        self.mark_fails(node, throws);
        let typed = Typed::new(node, ty.result.clone());
        if stepped {
            self.step(typed, span)
        } else {
            typed
        }
    }

    /// Checks the arguments of a call of a lambda that is wrong, for their
    /// own errors.
    fn lambda_args_unchecked(&mut self, args: &[Arg], trailing: Option<&BlockExpr>) -> Typed {
        for arg in args {
            self.arg_value(arg, None);
        }
        if let Some(block) = trailing {
            self.expr(&Expr::Block(block.clone()));
        }
        Typed::ERROR
    }

    /// Checks what a call gives a lambda's parameter whose type the call
    /// decides, `param`, and puts it in a slot. Returns the slot, if the
    /// argument is right, and its type.
    fn give_undecided(
        &mut self,
        param: &ParamTy,
        given: Given,
        spreads: &mut HashMap<TextRange, Spreading>,
    ) -> (Option<SlotAt>, Ty) {
        let typed = match given {
            Given::One(Arg::Spread(spread)) => {
                let item = match spreads.get(&spread.syntax().text_range()) {
                    Some(Spreading {
                        ty: Ty::Tuple(items),
                        next,
                        ..
                    }) => items[*next].clone(),
                    _ => return (None, Ty::Error),
                };
                let param = ParamTy {
                    ty: item.clone(),
                    ..param.clone()
                };
                let (slot, _, _) = self.give_spread_item(&param, &spread, spreads);
                return (slot, item);
            }
            Given::One(arg) => self.arg_value(&arg, None),
            Given::Block(block) => match block.params() {
                Some(params) => {
                    let span = self.span(block.syntax());
                    let body = BodySyntax::Expr(Expr::Block(block.clone()));
                    self.lambda_from(Some(params), body, None, span, false).0
                }
                None => self.expr(&Expr::Block(block)),
            },
            Given::Rest(args) => {
                for arg in &args {
                    self.arg_value(arg, None);
                }
                if let Some(first) = args.first() {
                    let span = self.span(first.syntax());
                    self.report(
                        Diagnostic::error(
                            format!(
                                "{}'s type must be written, to give it arguments",
                                param
                                    .name
                                    .as_deref()
                                    .map_or_else(|| "the rest parameter".to_owned(), quoted)
                            ),
                            span,
                        )
                        .with_help("write the type of its items, as in `...rest: Int`"),
                    );
                }
                return (None, Ty::Error);
            }
            Given::Nothing => return (None, Ty::Error),
        };
        let slot = typed.node.map(|node| self.slot(node));
        (slot, typed.ty)
    }

    /// `typed`, given where a value of type `expected` is wanted, at
    /// `span`: if it is a lambda checked at each call and `expected` is a
    /// callable type, its instance for that type's parameters, which is a
    /// callable of a type of its own. Otherwise `typed` itself.
    pub(crate) fn settle(&mut self, typed: Typed, expected: &Ty, span: Span) -> Typed {
        let Ty::Lambda(lambda) = &typed.ty else {
            return typed;
        };
        let members = expected.members();
        let targets: Vec<&Arc<FnTy>> = members
            .iter()
            .filter_map(|member| match member {
                Ty::Function(function) => Some(function),
                _ => None,
            })
            .collect();
        let [target] = targets[..] else {
            return typed;
        };
        let Some(generic) = self.generics.get(&lambda.id) else {
            return Typed::ERROR;
        };
        if generic.failed {
            return Typed::ERROR;
        }
        // Each parameter takes the type the callable type gives it. One the
        // callable type has none for keeps its own, if it has one.
        let mut params = Vec::with_capacity(generic.param_tys.len());
        for (index, (param, undecided)) in
            generic.param_tys.iter().zip(&generic.undecided).enumerate()
        {
            match target.params.get(index) {
                Some(theirs) => params.push((theirs.ty.clone(), is_call_only(theirs))),
                None if !undecided => params.push((param.ty.clone(), false)),
                // It does not fit, which the caller reports.
                None => return typed,
            }
        }
        let key = Key {
            params,
            gives_nothing: target.result == Ty::empty_object(),
        };
        match self.instance(&lambda.id, key, span) {
            Checked::Done(body, ty) => {
                let Some(node) = typed.node else {
                    return Typed::ERROR;
                };
                let node = self.add(
                    NodeKind::Specialize {
                        function: node,
                        body,
                    },
                    span,
                );
                Typed::new(node, Ty::Function(ty))
            }
            Checked::Failed(problems) => {
                let diagnostic = Diagnostic::error(
                    format!(
                        "{BODY_OF}{} does not work as `{target}`",
                        lambda_name(&lambda.shown)
                    ),
                    span,
                );
                self.report_instance(diagnostic, &problems, lambda);
                Typed::ERROR
            }
            Checked::Reported => Typed::ERROR,
        }
    }

    /// Reports `diagnostic`, about an instance of `lambda` that is wrong,
    /// with what is wrong in its body.
    fn report_instance(
        &mut self,
        mut diagnostic: Diagnostic,
        problems: &[(Span, String)],
        lambda: &LambdaTy,
    ) {
        const MOST: usize = 3;
        // Inside another instance, each problem is passed on as it is, so
        // that the outermost call shows what is wrong, not only where.
        if self.instances_checking > 0 {
            self.report(diagnostic);
            for (span, message) in problems {
                self.report(Diagnostic::error(message.clone(), *span));
            }
            return;
        }
        // What is wrong first, then the calls of lambdas that led to it,
        // each once.
        let mut shown: Vec<&(Span, String)> = Vec::new();
        for problem in problems {
            if !shown.contains(&problem) {
                shown.push(problem);
            }
        }
        shown.sort_by_key(|(_, message)| message.starts_with(BODY_OF));
        for (span, message) in shown.into_iter().take(MOST) {
            diagnostic = diagnostic.with_label(*span, message.clone());
        }
        if let Some(generic) = self.generics.get(&lambda.id) {
            diagnostic = diagnostic.with_label(generic.span, "the lambda is written here");
        }
        diagnostic = diagnostic.with_note(
            "its body does not decide its parameters' types, so it is checked at each call, with the types of the call's arguments",
        );
        self.report(diagnostic);
    }

    /// The instance of lambda `id` for the types `key` gives, checking it if
    /// it has not been, for a use at `span`.
    fn instance(&mut self, id: &LambdaId, key: Key, span: Span) -> Checked {
        let Some(generic) = self.generics.get(id) else {
            return Checked::Reported;
        };
        if let Some((_, found, _)) = generic.instances.iter().find(|(made, _, _)| *made == key) {
            return match found {
                Instance::Done(body, ty) => Checked::Done(*body, ty.clone()),
                Instance::Failed(problems) => Checked::Failed(problems.clone()),
                Instance::Checking => {
                    self.report(
                        Diagnostic::error(
                            "this lambda is called with the same types of arguments while those are being checked",
                            span,
                        )
                        .with_label(generic.span, "the lambda is written here")
                        .with_note(
                            "it is given to itself, so its result's type depends on itself",
                        )
                        .with_help("write the types of its parameters"),
                    );
                    Checked::Reported
                }
            };
        }
        if generic.instances.len() >= MAX_INSTANCES {
            if generic.too_many {
                return Checked::Reported;
            }
            let lambda_span = generic.span;
            self.generics.get_mut(id).expect("found above").too_many = true;
            self.report(
                Diagnostic::error(
                    format!(
                        "this lambda is called with more than {MAX_INSTANCES} different types of arguments"
                    ),
                    span,
                )
                .with_label(lambda_span, "the lambda is written here")
                .with_note("it is checked again for each, which would take too long")
                .with_help("write the types of its parameters"),
            );
            return Checked::Reported;
        }
        if self.instances_checking >= MAX_NESTED_INSTANCES
            || self.nesting() >= crate::function::MAX_NESTED_DEFINITIONS
        {
            self.too_deep_here();
            self.report(
                Diagnostic::error(
                    "too many lambdas are checked for calls one inside another",
                    span,
                )
                .with_help("write the types of the lambdas' parameters"),
            );
            return Checked::Reported;
        }
        let made = self.builder.body_count();
        self.generic_log.push((made, *id));
        let generic = self.generics.get_mut(id).expect("found above");
        generic
            .instances
            .push((key.clone(), Instance::Checking, made));
        let index = generic.instances.len() - 1;
        let spec = FunctionSpec {
            params: generic.params.clone(),
            expected: Some(Arc::new(FnTy {
                type_params: Vec::new(),
                params: generic
                    .param_tys
                    .iter()
                    .zip(&key.params)
                    .map(|(param, (ty, call_only))| ParamTy {
                        ty: ty.clone(),
                        escaping: matches!(ty, Ty::Function(_)) && !call_only,
                        ..param.clone()
                    })
                    .collect(),
                result: if key.gives_nothing {
                    Ty::empty_object()
                } else {
                    Ty::Any
                },
                // Whether it is ordered is inferred at each call too.
                ordered: true,
                throws: None,
                thunk: false,
            })),
            result: None,
            ordered: false,
            body: generic.body.clone(),
            def: None,
            inferred: Vec::new(),
            probing: false,
            method: None,
            receiver: None,
            static_fn: false,
            carried: Vec::new(),
            type_params: None,
            throws: None,
            span: generic.span,
        };
        let context = Context {
            scopes: generic.context.scopes.clone(),
            versions: generic.context.versions.clone(),
            narrowings: generic.context.narrowings.clone(),
            callables: generic.context.callables.clone(),
            open: generic.context.open.clone(),
        };
        let lambda = generic.lambda;

        // Checked as if where the lambda is made.
        let saved = self.enter_context(context);
        let mark = self.diagnostics.len();
        self.instances_checking += 1;
        let (checked, _, _) = self.function(spec);
        self.instances_checking -= 1;
        let problems: Vec<(Span, String)> = self
            .diagnostics
            .drain_from(mark)
            .filter(|diagnostic| diagnostic.is_error())
            .map(|diagnostic| (diagnostic.primary.span, diagnostic.message))
            .collect();
        self.leave_context(saved);

        let (instance, result) = match checked {
            Ok((body, ty)) if problems.is_empty() => {
                self.builder.set_instance_of(body, lambda);
                (Instance::Done(body, ty.clone()), Checked::Done(body, ty))
            }
            _ if !problems.is_empty() => (
                Instance::Failed(problems.clone()),
                Checked::Failed(problems),
            ),
            // Wrong only because something it was given is.
            _ => (Instance::Failed(Vec::new()), Checked::Reported),
        };
        if let Some(generic) = self.generics.get_mut(id)
            && let Some(entry) = generic.instances.get_mut(index)
        {
            entry.1 = instance;
        }
        match result {
            Checked::Failed(problems) if problems.is_empty() => Checked::Reported,
            other => other,
        }
    }

    /// Puts the checker where `context` was, returning where it was.
    fn enter_context(&mut self, context: Context) -> Saved {
        let versions = context
            .versions
            .into_iter()
            .map(|(id, version)| {
                let now = std::mem::replace(&mut self.scopes.bindings[id.0].current, version);
                (id, now)
            })
            .collect();
        Saved {
            scopes: std::mem::replace(&mut self.scopes.scopes, context.scopes),
            versions,
            narrowings: std::mem::replace(&mut self.flow.narrowings, context.narrowings),
            callables: std::mem::replace(&mut self.callables, context.callables),
            loops: std::mem::take(&mut self.flow.loops),
            declaring: self.declaring.take(),
            control: std::mem::take(&mut self.flow.control),
            diverging: std::mem::take(&mut self.flow.diverging),
            probe: self.probe.take(),
            open: self.builder.open_only(context.open),
        }
    }

    /// Puts the checker back where it was before
    /// [`enter_context`](Self::enter_context).
    fn leave_context(&mut self, saved: Saved) {
        self.builder.reopen_only(saved.open);
        self.probe = saved.probe;
        self.flow.diverging = saved.diverging;
        self.flow.control = saved.control;
        self.declaring = saved.declaring;
        self.flow.loops = saved.loops;
        self.callables = saved.callables;
        self.flow.narrowings = saved.narrowings;
        self.scopes.scopes = saved.scopes;
        for (id, version) in saved.versions.into_iter().rev() {
            self.scopes.bindings[id.0].current = version;
        }
    }
}

/// Where the checker was before it entered a lambda's context.
struct Saved {
    scopes: Vec<Scope>,
    versions: Vec<(BindingId, Version)>,
    narrowings: Vec<Narrowing>,
    callables: Vec<Callable>,
    loops: Vec<LoopContext>,
    declaring: Option<Arc<str>>,
    control: bool,
    diverging: bool,
    probe: Option<crate::function::Probe>,
    open: Vec<BodyId>,
}

/// How diagnostics show a lambda with `params`, whose types are
/// `param_tys`, of which those `undecided` each call decides: its
/// parameters, with the types of the others, as in `(a, b: Int) => …`.
fn shown(params: Option<&ParamList>, param_tys: &[ParamTy], undecided: &[bool]) -> String {
    let written: Vec<String> = params
        .map(|list| {
            list.params()
                .zip(param_tys)
                .zip(undecided)
                .map(|((param, ty), undecided)| {
                    let rest = if ty.rest { "..." } else { "" };
                    let pattern = match param.pattern() {
                        Some(Pattern::Name(name)) => name.text().map_or_else(
                            || "_".to_owned(),
                            |name| gcsl2_syntax::name::display(&name).into_owned(),
                        ),
                        Some(other) => other.syntax().text().to_string(),
                        None => "_".to_owned(),
                    };
                    if *undecided {
                        format!("{rest}{pattern}")
                    } else {
                        format!("{rest}{pattern}: {}", ty.ty)
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    format!("({}) => …", written.join(", "))
}

/// How a diagnostic names a lambda shown as `shown`.
fn lambda_name(shown: &str) -> String {
    format!("`{shown}`")
}

/// `parts` joined as a list in a sentence: "a, b and c".
fn join(parts: &[String]) -> String {
    match parts {
        [] => String::new(),
        [only] => only.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}
