//! Definitions, lambdas, calls and `return`.
//!
//! # Definitions
//!
//! A definition, `fn name(…) { … }`, can be used anywhere in its block,
//! before or after it is declared. Its body is checked once, where it is
//! first needed: at its first use, or at its declaration if nothing uses it
//! before. Either way it is checked as if it were where it is declared: it
//! sees its block's names, not those of the code that first used it, and
//! its body is built in the body of the program its block is in.
//!
//! A definition reads the bindings declared above it, with the values they
//! have where it is declared. One used before its declaration was checked
//! with the values they had at that first use, so at its declaration every
//! binding its body read must still have the same value, and the same name
//! must still mean it. A binding declared after the first use cannot be
//! read at all. So the code a definition runs only ever refers to values
//! made before it is first used, as a binding's value does: no value ever
//! needs itself, and the runtime's lazy values never form a cycle.
//!
//! A definition that calls itself, or that calls one that calls it, needs
//! its result's type written: it is used before its body has been checked.
//!
//! # Function values
//!
//! A reference to a definition, and a lambda, make a function value that
//! captures the slots its body reads from around it. A function never
//! captures itself or another definition: a reference to one makes it anew
//! from the slots of the code it is in. See [`gcsl2_runtime::ir`].
//!
//! # Results
//!
//! A body is a block, so it gives an object of its fields, otherwise its
//! last expression, otherwise `{}`. `return` leaves it early. Each `return`
//! is an exit of the body, as `break` is of a loop's iteration, and the
//! body's result is chosen among them by the same control plan, so a body
//! stays lazy: a call computes only what decides which value it gives.
//!
//! # Calls
//!
//! Arguments are matched to parameters by position and by name. Each is
//! put in a slot, so that the function computes only those it needs. A
//! function converts its arguments to its parameters' types, and its
//! result to its declared result type, so that a value given a type with
//! fewer fields loses the others whichever way the function is reached.

use std::collections::HashMap;
use std::sync::Arc;

use gcsl2_diagnostics::{Diagnostic, Span, TextRange};
use gcsl2_runtime::ir::{BodyId, Coercion, ExitKind, ListNode, ListSource, NodeKind};
use gcsl2_runtime::{Int, Sequence, Value};
use gcsl2_syntax::ast::{
    Arg, BlockExpr, CallExpr, Expr, FnDef, LambdaExpr, ParamList, Pattern, ReturnExpr, Stmt,
};
use gcsl2_syntax::name;

use crate::block::{BindingId, BindingInfo};
use crate::control::LoopContext;
use crate::expr::quoted;
use crate::suggest::similar;
use crate::ty::{FnTy, ObjectTy, ParamTy};
use crate::{Checker, SlotAt, Ty, Typed};

/// How many definitions can be checked one inside another, each first used
/// in the one before it, before it is reported.
const MAX_NESTED_DEFINITIONS: usize = 64;

/// Identifies a definition.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct DefId(usize);

/// A definition, `fn name(…) { … }`.
pub(crate) struct Def {
    syntax: FnDef,
    name: Arc<str>,
    binding: BindingId,
    /// The index of the scope of the block it is declared in.
    scope: usize,
    /// The body of the program its block is in.
    parent: BodyId,
    /// How many bodies are open when that one is the innermost.
    depth: usize,
    /// How many narrowings were known when its block began: those that
    /// hold where it is declared, if it is checked before.
    narrowings: usize,
    state: DefState,
    /// The bindings from outside it that its body read.
    reads: Vec<OuterRead>,
}

/// Where checking a definition has got to.
#[derive(Clone, Debug)]
pub(crate) enum DefState {
    Unchecked,
    /// Being checked, in `body`. Its type is known once its parameters
    /// have been, if its result's type is written.
    Checking {
        body: BodyId,
        signature: Option<Arc<FnTy>>,
    },
    Checked {
        body: BodyId,
        ty: Arc<FnTy>,
    },
    /// Checked, and wrong. Its type, if it is known, lets uses of it be
    /// checked without reporting it again.
    Failed {
        ty: Option<Arc<FnTy>>,
    },
}

/// A read, by a callable's body, of a binding from outside it.
#[derive(Clone, Debug)]
pub(crate) struct OuterRead {
    name: Arc<str>,
    binding: BindingId,
    seq: u64,
    span: Span,
}

/// A callable whose body is being checked.
pub(crate) struct Callable {
    /// The index of the scope of its parameters: bindings in the scopes
    /// below it are from outside it.
    pub(crate) scope: usize,
    reads: Vec<OuterRead>,
}

/// What a callable's body is.
enum BodySyntax {
    /// A definition's block.
    Block(BlockExpr),
    /// A lambda's body, a block or an expression, or a trailing block.
    Expr(Expr),
}

/// What checking a lambda's body on trial found about the parameters
/// whose types nothing gave: the type the first use of each wanted.
#[derive(Default)]
pub(crate) struct Probe {
    /// Each such parameter's index and binding, and what it was wanted
    /// as, if anything.
    params: Vec<(usize, BindingId, Option<Ty>)>,
}

/// A callable that has been checked: its body and type, or, if it is
/// wrong, its type if that is known.
type CheckedFunction = Result<(BodyId, Arc<FnTy>), Option<Arc<FnTy>>>;

/// A callable to check.
struct FunctionSpec {
    params: Option<ParamList>,
    /// The parameters' types where it is given, for a lambda.
    expected: Option<Arc<FnTy>>,
    /// The result's type, if it is written.
    result: Option<gcsl2_syntax::ast::TypeExpr>,
    pure: bool,
    body: BodySyntax,
    /// The definition it is, if it is one.
    def: Option<DefId>,
    /// For a lambda, the types its parameters' first uses want, found on
    /// trial, by parameter.
    inferred: Vec<Option<Ty>>,
    /// Whether it is checked on trial, to find those types.
    probing: bool,
    span: Span,
}

/// A parameter, matched with what a call gives it.
enum Given {
    /// Nothing: it takes its default.
    Nothing,
    /// One value.
    One(Arg),
    /// A trailing block.
    Block(BlockExpr),
    /// The items left, for a rest parameter.
    Rest(Vec<Arg>),
}

/// Where checking definitions had got to, to go back to after checking a
/// loop's body on trial: a definition first checked on trial is checked
/// again.
pub(crate) struct DefsCheckpoint {
    count: usize,
    states: Vec<(DefState, Vec<OuterRead>)>,
}

impl Checker {
    /// Where checking definitions has got to.
    pub(crate) fn defs_checkpoint(&self) -> DefsCheckpoint {
        DefsCheckpoint {
            count: self.defs.len(),
            states: self
                .defs
                .iter()
                .map(|def| (def.state.clone(), def.reads.clone()))
                .collect(),
        }
    }

    /// Goes back to `checkpoint`.
    pub(crate) fn restore_defs(&mut self, checkpoint: DefsCheckpoint) {
        self.defs.truncate(checkpoint.count);
        for (def, (state, reads)) in self.defs.iter_mut().zip(checkpoint.states) {
            def.state = state;
            def.reads = reads;
        }
        let count = checkpoint.count;
        self.def_at.retain(|_, id| id.0 < count);
    }

    /// Declares the definitions among a block's `statements`, so that they
    /// can be used anywhere in it.
    pub(crate) fn declare_definitions(&mut self, statements: &[Stmt]) {
        let object = statements.iter().any(|statement| match statement {
            Stmt::Binding(binding) => binding.let_token().is_none() && binding.name().is_some(),
            Stmt::Spread(_) => true,
            _ => false,
        });
        self.scopes.current().object = object;
        let mut declared: HashMap<Arc<str>, Span> = HashMap::new();
        for statement in statements {
            let Stmt::FnDef(def) = statement else {
                continue;
            };
            let Some(name_node) = def.name() else {
                continue;
            };
            let Some(name) = name_node.text() else {
                continue;
            };
            let name: Arc<str> = name.into();
            let name_span = self.span(name_node.syntax());
            if let Some(first) = declared.get(&name) {
                self.report(
                    Diagnostic::error(format!("{} is defined twice", quoted(&name)), name_span)
                        .with_label(*first, "first defined here"),
                );
                continue;
            }
            declared.insert(name.clone(), name_span);
            let binding = BindingId(self.scopes.bindings.len());
            let current = self.version(None, Ty::Error, name_span);
            self.scopes.bindings.push(BindingInfo {
                name: name.clone(),
                name_span,
                local: !object,
                mut_range: None,
                written: None,
                declared: Ty::Error,
                current,
                read: false,
                assigned: false,
                def: Some(DefId(self.defs.len())),
            });
            self.def_at
                .insert(def.syntax().text_range(), DefId(self.defs.len()));
            self.defs.push(Def {
                syntax: def.clone(),
                name: name.clone(),
                binding,
                scope: self.scopes.scopes.len() - 1,
                parent: self.builder.current_body(),
                depth: self.builder.depth(),
                narrowings: self.narrowings.len(),
                state: DefState::Unchecked,
                reads: Vec::new(),
            });
            self.scopes.current().names.insert(name, binding);
        }
    }

    /// `fn name(…) { … }` where it is declared: checks it if nothing used
    /// it before, and otherwise makes sure that what it read is still what
    /// it would read here.
    pub(crate) fn fn_def_statement(&mut self, def: &FnDef) {
        let Some(&id) = self.def_at.get(&def.syntax().text_range()) else {
            // A definition that is not declared, because it is wrong, is
            // still checked for its own errors.
            return;
        };
        let checked = self.ensure_checked(id, None);
        let binding = self.defs[id.0].binding;
        let name = self.defs[id.0].name.clone();
        self.scopes.current().names.insert(name.clone(), binding);
        self.verify_reads(id);
        // A definition in an object block is a field of its object.
        if self.scopes.current().object {
            let name_span = self.scopes.bindings[binding.0].name_span;
            let (slot, ty) = match checked {
                Some((body, ty)) => {
                    let node = self.add(
                        NodeKind::Closure {
                            body,
                            up: 0,
                            name: name.clone(),
                            this: None,
                        },
                        name_span,
                    );
                    (Some(self.slot(node)), Ty::Function(ty))
                }
                None => (None, Ty::Error),
            };
            let version = self.version(slot, ty.clone(), name_span);
            let info = &mut self.scopes.bindings[binding.0];
            info.current = version;
            info.declared = ty;
            info.read = true;
            self.add_field(name, binding, name_span);
        }
    }

    /// Reports each binding definition `id`'s body read that, where it is
    /// declared, has another value, or that its name no longer means.
    fn verify_reads(&mut self, id: DefId) {
        let reads = std::mem::take(&mut self.defs[id.0].reads);
        let def_name = self.defs[id.0].name.clone();
        let def_span = self.scopes.bindings[self.defs[id.0].binding.0].name_span;
        for read in &reads {
            let now = self.scopes.lookup(&read.name).map(|(id, _)| id);
            let same = now == Some(read.binding)
                && self.scopes.bindings[read.binding.0].current.seq == read.seq;
            if same {
                continue;
            }
            let shown = quoted(&read.name);
            let what = if now == Some(read.binding) {
                format!("{shown} changes between them")
            } else {
                format!("{shown} is declared again between them")
            };
            self.report(
                Diagnostic::error(
                    format!(
                        "{} is used before it is declared, and {what}",
                        quoted(&def_name)
                    ),
                    def_span,
                )
                .with_label(read.span, format!("{} reads {shown} here", quoted(&def_name)))
                .with_note(
                    "a definition reads the bindings above it as they are where it is declared, so they must be the same where it is first used",
                )
                .with_help(format!(
                    "declare {} before its first use",
                    quoted(&def_name)
                )),
            );
            return;
        }
    }

    /// The body and type of definition `id`, checking it if it has not
    /// been; `None` if it is wrong, having reported it. `used` is where it
    /// is used, if it is used rather than declared.
    fn ensure_checked(&mut self, id: DefId, used: Option<Span>) -> Option<(BodyId, Arc<FnTy>)> {
        match self.defs[id.0].state.clone() {
            DefState::Checked { body, ty } => Some((body, ty)),
            DefState::Failed { .. } => None,
            DefState::Checking { body, signature } => match signature {
                Some(ty) => Some((body, ty)),
                None => {
                    let name = quoted(&self.defs[id.0].name);
                    let span = used.unwrap_or_else(|| self.span(self.defs[id.0].syntax.syntax()));
                    let declared = self.scopes.bindings[self.defs[id.0].binding.0].name_span;
                    self.report(
                        Diagnostic::error(
                            format!("{name} is used while its own result is worked out"),
                            span,
                        )
                        .with_label(declared, format!("{name} is declared here"))
                        .with_note(format!(
                            "{name} calls itself, or calls something that calls it, so its result's type cannot be inferred"
                        ))
                        .with_help(format!(
                            "write the type of {name}'s result, as in `fn {}(…): Int {{ … }}`",
                            name::display(&self.defs[id.0].name)
                        )),
                    );
                    None
                }
            },
            DefState::Unchecked => {
                if self.on_demand.len() >= MAX_NESTED_DEFINITIONS {
                    let span = used.unwrap_or_else(|| self.span(self.defs[id.0].syntax.syntax()));
                    self.report(
                        Diagnostic::error(
                            "too many definitions are used before they are declared, each by the one before",
                            span,
                        )
                        .with_help("declare definitions before the code that uses them"),
                    );
                    self.defs[id.0].state = DefState::Failed { ty: None };
                    return None;
                }
                self.check_definition(id)
            }
        }
    }

    /// Checks definition `id` as if where it is declared: in its block's
    /// scope and body, with what is known where its block begins.
    fn check_definition(&mut self, id: DefId) -> Option<(BodyId, Arc<FnTy>)> {
        let def = &self.defs[id.0];
        let syntax = def.syntax.clone();
        // A definition without a body has been reported by the parser.
        let Some(body) = syntax.body() else {
            self.defs[id.0].state = DefState::Failed { ty: None };
            return None;
        };
        let (parent, scope, narrowings) = (def.parent, def.scope, def.narrowings);
        // What the code that first used it sees is hidden from it.
        let suspended = self.builder.suspend_to(parent);
        let hidden_scopes = self.scopes.scopes.split_off(scope + 1);
        let hidden_narrowings = self
            .narrowings
            .split_off(narrowings.min(self.narrowings.len()));
        let loops = std::mem::take(&mut self.loops);
        let callables = std::mem::take(&mut self.callables);
        let declaring = self.declaring.take();
        let control = std::mem::take(&mut self.control);
        self.on_demand.push(id);

        let spec = FunctionSpec {
            params: syntax.params(),
            expected: None,
            result: syntax.result(),
            pure: syntax.arrow().is_none(),
            body: BodySyntax::Block(body),
            def: Some(id),
            inferred: Vec::new(),
            probing: false,
            span: self.span(syntax.syntax()),
        };
        let (checked, reads) = self.function(spec);

        self.on_demand.pop();
        self.control = control;
        self.declaring = declaring;
        self.callables = callables;
        self.loops = loops;
        self.narrowings.extend(hidden_narrowings);
        self.scopes.scopes.extend(hidden_scopes);
        self.builder.reopen(suspended);

        let def = &mut self.defs[id.0];
        def.reads = reads;
        def.state = match &checked {
            Ok((body, ty)) => DefState::Checked {
                body: *body,
                ty: ty.clone(),
            },
            Err(ty) => DefState::Failed { ty: ty.clone() },
        };
        let ty = match &checked {
            Ok((_, ty)) => Ty::Function(ty.clone()),
            Err(Some(ty)) => Ty::Function(ty.clone()),
            Err(None) => Ty::Error,
        };
        let binding = def.binding;
        self.scopes.bindings[binding.0].declared = ty.clone();
        self.scopes.bindings[binding.0].current.ty = ty;
        checked.ok()
    }

    /// A reference, at `span`, to definition `id`: a new function value.
    pub(crate) fn def_ref(&mut self, id: DefId, span: Span) -> Typed {
        let checked = self.ensure_checked(id, Some(span));
        let Some((body, ty)) = checked else {
            let ty = match &self.defs[id.0].state {
                DefState::Failed { ty: Some(ty) } => Ty::Function(ty.clone()),
                _ => Ty::Error,
            };
            return Typed { node: None, ty };
        };
        let up = self
            .builder
            .depth()
            .checked_sub(self.defs[id.0].depth)
            .expect("a definition is used inside its block");
        let node = self.add(
            NodeKind::Closure {
                body,
                up: u32::try_from(up).expect("bodies nest fewer than 2 ** 32 deep"),
                name: self.defs[id.0].name.clone(),
                this: None,
            },
            span,
        );
        Typed::new(node, Ty::Function(ty))
    }

    /// Records, for each callable being checked that `name`, read at
    /// `span`, is from outside, that its body read that version of it.
    pub(crate) fn note_outer_read(&mut self, name: &str, id: BindingId, found: usize, span: Span) {
        let seq = self.scopes.bindings[id.0].current.seq;
        for callable in self.callables.iter_mut().rev() {
            if found >= callable.scope {
                break;
            }
            callable.reads.push(OuterRead {
                name: name.into(),
                binding: id,
                seq,
                span,
            });
        }
    }

    /// If code is checked inside a callable and the binding found in
    /// scope `found` is from outside it, the callable's scope.
    pub(crate) fn outside_callable(&self, found: usize) -> bool {
        self.callables
            .last()
            .is_some_and(|callable| found < callable.scope)
    }

    /// Adds a note to `diagnostic`, about a name that is not defined, if a
    /// definition checked before its declaration reads a binding of that
    /// name declared after its first use.
    pub(crate) fn explain_undeclared(&mut self, name: &str, diagnostic: Diagnostic) -> Diagnostic {
        let Some(&id) = self.on_demand.last() else {
            return diagnostic;
        };
        let def = &self.defs[id.0];
        let Some(block) = def.syntax.syntax().parent() else {
            return diagnostic;
        };
        let def_start = def.syntax.syntax().text_range().start();
        let declared = block
            .children()
            .filter_map(Stmt::cast)
            .find_map(|statement| {
                let Stmt::Binding(binding) = statement else {
                    return None;
                };
                let found = binding.name()?;
                (found.text()? == name && found.syntax().text_range().start() < def_start)
                    .then(|| found.syntax().text_range())
            });
        let Some(declared) = declared else {
            return diagnostic;
        };
        self.excused.insert(declared);
        diagnostic
            .with_label(
                Span::new(self.file, declared),
                format!("{} is declared here", quoted(name)),
            )
            .with_note(format!(
                "{} is used before {} is declared, so it cannot read it",
                quoted(&def.name),
                quoted(name)
            ))
            .with_help(format!(
                "declare {} before the first use of {}",
                quoted(name),
                quoted(&def.name)
            ))
    }

    /// Checks a callable's parameters and body, building its body of the
    /// program. Returns its body and type, or, if it is wrong, its type if
    /// that is known; and the bindings from outside it that it read.
    fn function(&mut self, spec: FunctionSpec) -> (CheckedFunction, Vec<OuterRead>) {
        let params: Vec<gcsl2_syntax::ast::Param> = spec
            .params
            .as_ref()
            .map(|list| list.params().collect())
            .unwrap_or_default();
        let body = self.builder.begin_body(params.len());
        let depth = self.builder.depth();
        self.scopes.push();
        let scope = self.scopes.scopes.len() - 1;
        self.callables.push(Callable {
            scope,
            reads: Vec::new(),
        });
        let outer_loops = std::mem::replace(&mut self.loops, vec![LoopContext::callable()]);
        let lambda = spec.def.is_none();

        let branch = self.branch(&[], |this| {
            let mut ok = true;
            let mut param_tys: Vec<ParamTy> = Vec::with_capacity(params.len());
            let mut rest_seen: Option<Span> = None;
            for (index, param) in params.iter().enumerate() {
                let span = this.span(param.syntax());
                let input = SlotAt {
                    depth,
                    slot: this.builder.input(index),
                };
                let rest = param.rest().is_some();
                if let Some(first) = rest_seen {
                    this.report(
                        Diagnostic::error("`...` takes the arguments left, so it must come last", first)
                            .with_label(span, "this parameter comes after it"),
                    );
                    ok = false;
                }
                if rest {
                    rest_seen = Some(span);
                }
                let written = param.ty().map(|annotation| this.annotation(&annotation));
                let mut ty = match written {
                    Some(Some(ty)) => Some(ty),
                    Some(None) => {
                        ok = false;
                        Some(Ty::Error)
                    }
                    None => None,
                };
                let default = param.default();
                if let Some(default) = &default {
                    let default_span = this.span(default.syntax());
                    let typed = this.expr(default);
                    let converted = match &ty {
                        Some(expected) => match this.convert(typed.clone(), expected, default_span) {
                            Some(converted) => converted,
                            None => {
                                this.report(Diagnostic::error(
                                    format!(
                                        "this default is {}, but the parameter is `{expected}`",
                                        typed.ty.with_article()
                                    ),
                                    default_span,
                                ));
                                ok = false;
                                Typed::ERROR
                            }
                        },
                        None => typed,
                    };
                    match converted.node {
                        Some(node) => {
                            let slot = this.slot(node);
                            this.builder.set_default(index, slot.slot);
                        }
                        None => ok = false,
                    }
                    // A default's literal type would make the parameter
                    // accept only that value.
                    ty = Some(ty.unwrap_or_else(|| converted.ty.widen()));
                }
                let expected = spec
                    .expected
                    .as_ref()
                    .and_then(|expected| expected.params.get(index))
                    .map(|param| param.ty.clone());
                let inferred = spec.inferred.get(index).cloned().flatten();
                let probed = spec.probing && ty.is_none() && expected.is_none();
                let ty = match (ty, expected.or(inferred)) {
                    (Some(ty), _) | (None, Some(ty)) => ty,
                    // On trial, a parameter nothing gives a type to is wrong,
                    // so that its uses are accepted, and noted.
                    (None, None) if probed => Ty::Error,
                    (None, None) if lambda => Ty::Any,
                    (None, None) => {
                        let shown = match param.pattern() {
                            Some(Pattern::Name(name)) => name
                                .text()
                                .map_or_else(String::new, |name| format!("{} ", quoted(&name))),
                            _ => String::new(),
                        };
                        this.report(
                            Diagnostic::error(format!("the parameter {shown}needs a type"), span)
                                .with_note("a definition's parameter needs a written type, unless its default gives one")
                                .with_help("write its type after its name, as in `count: Int`"),
                        );
                        ok = false;
                        Ty::Error
                    }
                };
                let value_ty = if rest {
                    Ty::List(Arc::new(ty.clone()))
                } else {
                    ty.clone()
                };
                // The argument becomes exactly the parameter's type.
                let value = this.load(input, span);
                let value = match full_coercion(&value_ty) {
                    Some(coercion) => this.add(NodeKind::Coerce(value, Arc::new(coercion)), span),
                    None => value,
                };
                let slot = this.slot(value);
                let name = match param.pattern() {
                    Some(Pattern::Name(name)) => name.text().map(Arc::from),
                    _ => None,
                };
                if let Some(pattern) = param.pattern() {
                    let binding = BindingId(this.scopes.bindings.len());
                    this.declare_pattern(&pattern, Some(slot), value_ty);
                    if let (true, Some(probe), Pattern::Name(_)) = (probed, &mut this.probe, &pattern) {
                        probe.params.push((index, binding, None));
                    }
                }
                let escaping = param.escaping().is_some();
                if escaping && !matches!(ty, Ty::Function(_) | Ty::Error) {
                    let token = param.escaping().expect("checked above");
                    let at = Span::new(this.file, token.text_range());
                    this.report(
                        Diagnostic::error("only a callable parameter can be `escaping`", at)
                            .with_label(span, format!("this parameter is `{ty}`"))
                            .with_suggestion("remove `escaping`", at, ""),
                    );
                }
                param_tys.push(ParamTy {
                    name,
                    ty,
                    default: default.is_some(),
                    rest,
                    escaping,
                });
            }

            // Its type is known now if its result's is written, so that it
            // can call itself.
            let result_span = spec.result.as_ref().map(|result| this.span(result.syntax()));
            let result = spec
                .result
                .as_ref()
                .map(|result| this.type_expr(result, true));
            if let Some(None) = result {
                ok = false;
            }
            let result = result.flatten();
            if let (Some(def), Some(result)) = (spec.def, &result) {
                this.defs[def.0].state = DefState::Checking {
                    body,
                    signature: Some(Arc::new(FnTy {
                        params: param_tys.clone(),
                        result: result.clone(),
                        pure: spec.pure,
                    })),
                };
            } else if let Some(def) = spec.def {
                this.defs[def.0].state = DefState::Checking {
                    body,
                    signature: None,
                };
            }

            let body_expr = match &spec.body {
                BodySyntax::Block(block) => Expr::Block(block.clone()),
                BodySyntax::Expr(expr) => expr.clone(),
            };
            let body_span = this.span(body_expr.syntax());
            this.control = true;
            let value = this.expr(&body_expr);
            this.control = false;
            if !this.diverging {
                let slot = value.node.map(|node| this.slot(node));
                this.exit(ExitKind::Stop, Some(slot), value.ty.clone(), body_span);
            }
            (ok, param_tys, result.map(|result| (result, result_span)))
        });
        let (mut ok, params_ty, written) = branch.value;

        let context = self.loops.pop().expect("the callable's own context");
        self.loops = outer_loops;
        let callable = self.callables.pop().expect("this callable");

        // Each exit must fit the written result. The result is the union
        // of the exits' types if it is not written.
        let exits = context.exits;
        let result = match &written {
            Some((written, written_span)) => {
                for exit in &exits {
                    if exit.ty != Ty::Never && !exit.ty.fits_converting(written) {
                        let mut diagnostic = Diagnostic::error(
                            format!(
                                "this is {}, but the result is declared as `{written}`",
                                exit.ty.with_article()
                            ),
                            exit.span,
                        );
                        if let Some(written_span) = written_span {
                            diagnostic = diagnostic
                                .with_label(*written_span, "the result's type is written here");
                        }
                        self.report(diagnostic);
                        ok = false;
                    }
                }
                written.clone()
            }
            None => Ty::union(exits.iter().map(|exit| exit.ty.clone())),
        };
        let ty = Arc::new(FnTy {
            params: params_ty,
            result: result.clone(),
            pure: spec.pure,
        });

        let mut plan = context.plan;
        let plan = plan.pop().expect("the body's own sequence");
        let end = self.add(NodeKind::Unreachable, spec.span);
        let values: Vec<Option<Option<SlotAt>>> = exits.iter().map(|exit| exit.value).collect();
        let entry = self.plan_node(&plan, end, spec.span, &mut |this, index| {
            let slot = values[index]??;
            Some(this.load(slot, spec.span))
        });
        let entry = entry.filter(|_| ok);
        let entry = entry.map(|entry| {
            match written
                .as_ref()
                .and_then(|(written, _)| full_coercion(written))
            {
                Some(coercion) => self.add(NodeKind::Coerce(entry, Arc::new(coercion)), spec.span),
                None => entry,
            }
        });
        if let Some(entry) = entry {
            self.builder.set_entry(body, entry);
        }
        self.pop_scope();
        self.builder.end_body();
        let checked = match entry {
            Some(_) => Ok((body, ty)),
            None => Err(Some(ty)),
        };
        (checked, callable.reads)
    }

    /// A lambda, given where a callable of type `expected` is, if it is.
    pub(crate) fn lambda(&mut self, lambda: &LambdaExpr, expected: Option<&Ty>) -> Typed {
        let Some(body) = lambda.body() else {
            return Typed::ERROR;
        };
        let span = self.span(lambda.syntax());
        self.lambda_from(lambda.params(), body, expected, span)
    }

    /// A lambda with `params` and `body`, at `span`, given where a callable
    /// of type `expected` is, if it is.
    fn lambda_from(
        &mut self,
        params: Option<ParamList>,
        body: Expr,
        expected: Option<&Ty>,
        span: Span,
    ) -> Typed {
        let expected = match expected {
            Some(Ty::Function(function)) => Some(function.clone()),
            _ => None,
        };
        let declaring = self.declaring.take();
        let control = std::mem::take(&mut self.control);
        // A parameter that nothing gives a type to takes the type its first
        // use wants, found by checking the body on trial. A lambda inside
        // one being checked on trial takes `Any` there.
        let untyped = params.as_ref().is_some_and(|list| {
            list.params().enumerate().any(|(index, param)| {
                param.ty().is_none()
                    && expected
                        .as_ref()
                        .is_none_or(|expected| expected.params.get(index).is_none())
            })
        });
        let mut inferred: Vec<Option<Ty>> = Vec::new();
        if untyped && self.probe.is_none() {
            let checkpoint = self.checkpoint();
            self.probe = Some(Probe::default());
            let trial = FunctionSpec {
                params: params.clone(),
                expected: expected.clone(),
                result: None,
                pure: true,
                body: BodySyntax::Expr(body.clone()),
                def: None,
                inferred: Vec::new(),
                probing: true,
                span,
            };
            // Only what the trial noted is kept.
            let _ = self.function(trial);
            let probe = self.probe.take().unwrap_or_default();
            self.restore(checkpoint);
            for (index, _, wanted) in probe.params {
                if inferred.len() <= index {
                    inferred.resize(index + 1, None);
                }
                inferred[index] = wanted;
            }
        }
        let spec = FunctionSpec {
            params,
            expected,
            result: None,
            pure: true,
            body: BodySyntax::Expr(body),
            def: None,
            inferred,
            probing: false,
            span,
        };
        let (checked, _) = self.function(spec);
        self.control = control;
        self.declaring = declaring;
        match checked {
            Ok((body, ty)) => {
                let node = self.add(
                    NodeKind::Closure {
                        body,
                        up: 0,
                        name: "lambda".into(),
                        this: None,
                    },
                    span,
                );
                Typed::new(node, Ty::Function(ty))
            }
            Err(ty) => Typed {
                node: None,
                ty: ty.map_or(Ty::Error, Ty::Function),
            },
        }
    }

    /// `expr`, checked where a value of type `expected` is wanted: a
    /// lambda takes its parameters' types from it.
    pub(crate) fn expr_expecting(&mut self, expr: &Expr, expected: &Ty) -> Typed {
        match expr {
            Expr::Lambda(lambda) => self.lambda(lambda, Some(expected)),
            Expr::Paren(paren) => match paren.expr() {
                Some(inner) => self.expr_expecting(&inner, expected),
                None => Typed::ERROR,
            },
            _ => self.expr(expr),
        }
    }

    /// `return` or `return value`, which must be a statement in a
    /// callable's body, in `control` position.
    pub(crate) fn return_expr(&mut self, expr: &ReturnExpr, control: bool) -> Typed {
        let span = self.span(expr.syntax());
        let value = expr.value();
        let typed = match &value {
            Some(value) => self.expr(value),
            None => self.empty_object(span),
        };
        match self.loops.last() {
            None => {
                self.report(Diagnostic::error(
                    "`return` can only be used in a function or a lambda",
                    span,
                ));
                return Typed::ERROR;
            }
            Some(context) if !context.callable => {
                self.report(
                    Diagnostic::error("`return` inside a loop is not available yet", span)
                        .with_help("set a binding in the loop, and return after it"),
                );
                return Typed::ERROR;
            }
            Some(_) => {}
        }
        if !control {
            self.report(
                Diagnostic::error("`return` can only be used as a statement", span).with_note(
                    "`return` can stand on its own in a body, or in a branch of an `if` or a `match` that does",
                ),
            );
            return Typed::ERROR;
        }
        let value_span = value
            .as_ref()
            .map_or(span, |value| self.span(value.syntax()));
        let slot = typed.node.map(|node| self.slot(node));
        self.exit(ExitKind::Stop, Some(slot), typed.ty, value_span);
        self.diverging = true;
        Typed::new(self.add(NodeKind::Unreachable, span), Ty::Never)
    }

    /// `f(a, name = b, ...rest)`, with a trailing block if there is one.
    pub(crate) fn call(&mut self, call: &CallExpr) -> Typed {
        let span = self.span(call.syntax());
        let args: Vec<Arg> = call
            .args()
            .map(|list| list.args().collect())
            .unwrap_or_default();
        let trailing = call.trailing();
        let Some(callee_expr) = call.callee() else {
            return Typed::ERROR;
        };
        let callee_span = self.span(callee_expr.syntax());
        let callee = self.expr(&callee_expr);
        let function = match &callee.ty {
            Ty::Function(function) => function.clone(),
            Ty::Error | Ty::Never => {
                // Check the arguments anyway, for their own errors.
                for arg in &args {
                    self.arg_value(arg, None);
                }
                if let Some(block) = &trailing {
                    self.expr(&Expr::Block(block.clone()));
                }
                if callee.ty == Ty::Never
                    && let Some(node) = callee.node
                {
                    return self.diverge(&[node], span);
                }
                return Typed::ERROR;
            }
            other => {
                for arg in &args {
                    self.arg_value(arg, None);
                }
                let diagnostic = Diagnostic::error(
                    format!(
                        "only a function can be called, not {}",
                        other.with_article()
                    ),
                    callee_span,
                )
                .with_primary_label(format!("this is {}", other.with_article()));
                self.report(self.blame(diagnostic, &[callee_span]));
                return Typed::ERROR;
            }
        };

        // A spread's value is checked once: its type says how many
        // parameters it fills.
        let mut spreads: HashMap<TextRange, Spreading> = HashMap::new();
        for arg in &args {
            if let Arg::Spread(spread) = arg {
                let typed = spread
                    .value()
                    .map_or(Typed::ERROR, |value| self.expr(&value));
                let slot = typed.node.map(|node| self.slot(node));
                spreads.insert(
                    spread.syntax().text_range(),
                    Spreading {
                        slot,
                        ty: typed.ty,
                        next: 0,
                    },
                );
            }
        }
        let Some(given) = self.match_args(&function, &args, trailing.as_ref(), &spreads, span)
        else {
            for arg in &args {
                if !matches!(arg, Arg::Spread(_)) {
                    self.arg_value(arg, None);
                }
            }
            return Typed {
                node: None,
                ty: function.result.clone(),
            };
        };
        let mut ok = callee.node.is_some();
        let mut slots: Vec<Option<crate::SlotAt>> = Vec::with_capacity(given.len());
        let mut omitted: Vec<bool> = Vec::with_capacity(given.len());
        for (param, given) in function.params.iter().zip(given) {
            let (slot, fine, left_out) = self.give(param, given, &mut spreads);
            ok &= fine;
            slots.push(slot);
            omitted.push(left_out);
        }
        let ty = function.result.clone();
        if !ok {
            return Typed { node: None, ty };
        }
        let callee_node = callee.node.expect("checked above");
        let args = slots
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
        let node = self.add(
            NodeKind::Call {
                callee: callee_node,
                args,
            },
            span,
        );
        Typed::new(node, ty)
    }

    /// Checks an argument's value, for its own errors, where a value of
    /// type `expected` is wanted, if one is.
    fn arg_value(&mut self, arg: &Arg, expected: Option<&Ty>) -> Typed {
        let expr = match arg {
            Arg::Positional(expr) => Some(expr.clone()),
            Arg::Named(named) => named.value(),
            Arg::Spread(spread) => spread.value(),
        };
        match (expr, expected) {
            (Some(expr), Some(expected)) => self.expr_expecting(&expr, expected),
            (Some(expr), None) => self.expr(&expr),
            (None, _) => Typed::ERROR,
        }
    }

    /// Matches a call's arguments to `function`'s parameters: positional
    /// ones in order to the parameters without defaults, named ones by
    /// name, the trailing block to the last parameter without a default,
    /// and those left to a rest parameter. `None`, having reported it, if
    /// they do not match.
    fn match_args(
        &mut self,
        function: &FnTy,
        args: &[Arg],
        trailing: Option<&BlockExpr>,
        spreads: &HashMap<TextRange, Spreading>,
        span: Span,
    ) -> Option<Vec<Given>> {
        let params = &function.params;
        let mut given: Vec<Option<Given>> = params.iter().map(|_| None).collect();
        let positional: Vec<usize> = (0..params.len())
            .filter(|index| !params[*index].default && !params[*index].rest)
            .collect();
        let rest = params.iter().position(|param| param.rest);
        let mut ok = true;
        let mut next = 0;
        // The trailing block fills the last positional parameter.
        let block_param = trailing.and_then(|_| positional.last().copied());
        if let (Some(block), None) = (trailing, block_param) {
            self.report(
                Diagnostic::error(
                    "this function has no parameter for a block after its arguments",
                    self.span(block.syntax()),
                )
                .with_note(format!("it is `{function}`")),
            );
            ok = false;
        }
        let fill = positional
            .iter()
            .copied()
            .filter(|index| Some(*index) != block_param)
            .collect::<Vec<_>>();
        let mut rest_args: Vec<Arg> = Vec::new();
        let mut named_seen = false;
        for arg in args {
            match arg {
                Arg::Named(named) => {
                    named_seen = true;
                    let Some(name_node) = named.name() else {
                        ok = false;
                        continue;
                    };
                    let Some(name) = name_node.text() else {
                        ok = false;
                        continue;
                    };
                    let name_span = self.span(name_node.syntax());
                    let index = params
                        .iter()
                        .position(|param| param.name.as_deref() == Some(name.as_str()));
                    match index {
                        Some(index) if params[index].rest => {
                            self.report(Diagnostic::error(
                                format!(
                                    "{} takes the arguments left, so it cannot be given by name",
                                    quoted(&name)
                                ),
                                name_span,
                            ));
                            ok = false;
                        }
                        Some(index) if given[index].is_some() => {
                            self.report(Diagnostic::error(
                                format!("{} is given twice", quoted(&name)),
                                name_span,
                            ));
                            ok = false;
                        }
                        Some(index) => given[index] = Some(Given::One(arg.clone())),
                        None => {
                            let names = params.iter().filter_map(|param| param.name.as_deref());
                            let mut diagnostic = Diagnostic::error(
                                format!("this function has no parameter {}", quoted(&name)),
                                name_span,
                            )
                            .with_note(format!("it is `{function}`"));
                            if let Some(similar) = similar(&name, names) {
                                diagnostic = diagnostic.with_possible_suggestion(
                                    format!(
                                        "a parameter with a similar name exists: {}",
                                        quoted(similar)
                                    ),
                                    name_span,
                                    name::display(similar),
                                );
                            }
                            self.report(diagnostic);
                            ok = false;
                        }
                    }
                }
                Arg::Positional(_) | Arg::Spread(_) => {
                    let arg_span = self.span(arg.syntax());
                    if named_seen {
                        self.report(Diagnostic::error(
                            "an argument given by position must come before those given by name",
                            arg_span,
                        ));
                        ok = false;
                        continue;
                    }
                    if let Arg::Spread(spread) = arg {
                        // A list whose length is known fills parameters
                        // one by one; another can only fill a rest.
                        let length = match spreads.get(&spread.syntax().text_range()) {
                            Some(Spreading {
                                ty: Ty::Tuple(items),
                                ..
                            }) => Some(items.len()),
                            Some(Spreading { ty: Ty::Error, .. }) => {
                                ok = false;
                                continue;
                            }
                            _ => None,
                        };
                        match length {
                            Some(length) if next + length <= fill.len() => {
                                for _ in 0..length {
                                    given[fill[next]] = Some(Given::One(arg.clone()));
                                    next += 1;
                                }
                                continue;
                            }
                            _ if next < fill.len() => {
                                self.report(
                                    Diagnostic::error(
                                        "this list's length is not known before the program runs, so it can only give the arguments a `...rest` parameter takes",
                                        arg_span,
                                    )
                                    .with_note(format!("it is given to `{function}`")),
                                );
                                ok = false;
                                continue;
                            }
                            _ => {}
                        }
                    }
                    if next < fill.len() {
                        given[fill[next]] = Some(Given::One(arg.clone()));
                        next += 1;
                    } else if rest.is_some() {
                        rest_args.push(arg.clone());
                    } else if let Some(block_param) = block_param {
                        self.report(
                            Diagnostic::error(
                                format!(
                                    "the block after the arguments gives {}, so this argument has no parameter left",
                                    param_name(&params[block_param], block_param)
                                ),
                                arg_span,
                            )
                            .with_note(format!("it is `{function}`")),
                        );
                        ok = false;
                    } else {
                        let mut diagnostic = Diagnostic::error(
                            format!(
                                "this function takes {} by position",
                                match fill.len() {
                                    0 => "no arguments".to_owned(),
                                    1 => "1 argument".to_owned(),
                                    n => format!("{n} arguments"),
                                }
                            ),
                            arg_span,
                        )
                        .with_note(format!("it is `{function}`"));
                        if params.iter().any(|param| param.default) {
                            diagnostic = diagnostic
                                .with_note("a parameter with a default can only be given by name");
                        }
                        self.report(diagnostic);
                        ok = false;
                    }
                }
            }
        }
        if let (Some(index), Some(block)) = (block_param, trailing) {
            if given[index].is_some() {
                self.report(Diagnostic::error(
                    format!(
                        "the block after the arguments gives {}, which is given already",
                        param_name(&params[index], index)
                    ),
                    self.span(block.syntax()),
                ));
                ok = false;
            } else {
                given[index] = Some(Given::Block(block.clone()));
            }
        }
        if let Some(index) = rest {
            given[index] = Some(Given::Rest(rest_args));
        }
        let missing: Vec<(usize, &ParamTy)> = params
            .iter()
            .enumerate()
            .filter(|(index, param)| given[*index].is_none() && !param.default)
            .collect();
        // A call that is wrong already can lack arguments only because of
        // that.
        if ok && !missing.is_empty() {
            let message = match &missing[..] {
                [(index, one)] => format!("this call is missing {}", param_name(one, *index)),
                several => {
                    let names: Vec<String> = several
                        .iter()
                        .map(|(index, param)| match &param.name {
                            Some(name) => quoted(name),
                            None => format!("parameter {}", index + 1),
                        })
                        .collect();
                    format!("this call is missing the parameters {}", join_names(&names))
                }
            };
            self.report(
                Diagnostic::error(message, span).with_note(format!("it calls `{function}`")),
            );
            ok = false;
        }
        ok.then(|| {
            given
                .into_iter()
                .map(|given| given.unwrap_or(Given::Nothing))
                .collect()
        })
    }

    /// Checks what a call gives parameter `param`, and puts it in a slot.
    /// Returns the slot, if the argument is right, whether it is, and
    /// whether the argument is left out.
    fn give(
        &mut self,
        param: &ParamTy,
        given: Given,
        spreads: &mut HashMap<TextRange, Spreading>,
    ) -> (Option<SlotAt>, bool, bool) {
        match given {
            Given::Nothing => (None, true, true),
            Given::One(arg) => {
                let (typed, span) = match &arg {
                    Arg::Spread(spread) => {
                        // One item of a tuple: spreading a tuple gives each
                        // of its items to a parameter of its own.
                        return self.give_spread_item(param, spread, spreads);
                    }
                    _ => {
                        let span = self.span(arg.syntax());
                        (self.arg_value(&arg, Some(&param.ty)), span)
                    }
                };
                let fine = self.check_arg(param, &typed, &arg, span);
                let slot = typed.node.filter(|_| fine).map(|node| self.slot(node));
                (slot, fine && slot.is_some(), false)
            }
            Given::Block(block) => {
                let span = self.span(block.syntax());
                let typed = if matches!(param.ty, Ty::Function(_)) {
                    self.lambda_from(
                        block.params(),
                        Expr::Block(block.clone()),
                        Some(&param.ty),
                        span,
                    )
                } else if let Some(params) = block.params() {
                    self.report(
                        Diagnostic::error(
                            format!(
                                "{} is not a callable, so this block cannot have parameters",
                                param_name(param, 0)
                            ),
                            self.span(params.syntax()),
                        )
                        .with_note(format!(
                            "{} is `{}`",
                            param_name(param, 0),
                            param.ty
                        )),
                    );
                    return (None, false, false);
                } else {
                    self.expr(&Expr::Block(block.clone()))
                };
                let fine = if typed.ty.fits_converting(&param.ty) {
                    true
                } else {
                    if typed.ty != Ty::Error {
                        self.report(Diagnostic::error(
                            format!(
                                "this block is {}, but {} is `{}`",
                                typed.ty.with_article(),
                                param_name(param, 0),
                                param.ty
                            ),
                            span,
                        ));
                    }
                    false
                };
                let slot = typed.node.filter(|_| fine).map(|node| self.slot(node));
                (slot, fine && slot.is_some(), false)
            }
            Given::Rest(args) => {
                let mut items = Vec::new();
                let mut spread_nodes = Vec::new();
                let mut fine = true;
                let item_param = ParamTy {
                    rest: false,
                    ..param.clone()
                };
                for arg in &args {
                    let span = self.span(arg.syntax());
                    match arg {
                        Arg::Spread(spread) => {
                            let spreading = &spreads[&spread.syntax().text_range()];
                            let (ty, slot) = (spreading.ty.clone(), spreading.slot);
                            let list_ty = Ty::List(Arc::new(param.ty.clone()));
                            if !ty.fits_converting(&list_ty) {
                                if ty != Ty::Error {
                                    self.report(Diagnostic::error(
                                        format!(
                                            "this is {}, but {} takes `{}`",
                                            ty.with_article(),
                                            param_name(param, 0),
                                            param.ty
                                        ),
                                        span,
                                    ));
                                }
                                fine = false;
                                continue;
                            }
                            match slot {
                                Some(slot) => {
                                    let index = u32::try_from(spread_nodes.len())
                                        .expect("fewer than 2 ** 32 spreads");
                                    items.push(ListSource::Spread(index));
                                    let node = self.load(slot, span);
                                    spread_nodes.push(node);
                                }
                                None => fine = false,
                            }
                        }
                        _ => {
                            let typed = self.arg_value(arg, Some(&param.ty));
                            if !self.check_arg(&item_param, &typed, arg, span) {
                                fine = false;
                                continue;
                            }
                            match typed.node {
                                Some(node) => {
                                    let slot = self.slot(node);
                                    items.push(ListSource::Slot(self.slot_ref(slot)));
                                }
                                None => fine = false,
                            }
                        }
                    }
                }
                if !fine {
                    return (None, false, false);
                }
                let span = args
                    .first()
                    .map_or(Span::new(self.file, TextRange::default()), |arg| {
                        self.span(arg.syntax())
                    });
                let node = self.add(
                    NodeKind::List(ListNode {
                        spreads: spread_nodes,
                        items,
                    }),
                    span,
                );
                (Some(self.slot(node)), true, false)
            }
        }
    }

    /// Gives `param` the next item of the tuple `spread` spreads. Each
    /// parameter the spread fills gets the item at its own position.
    fn give_spread_item(
        &mut self,
        param: &ParamTy,
        spread: &gcsl2_syntax::ast::Spread,
        spreads: &mut HashMap<TextRange, Spreading>,
    ) -> (Option<SlotAt>, bool, bool) {
        let span = self.span(spread.syntax());
        let spreading = spreads
            .get_mut(&spread.syntax().text_range())
            .expect("every spread is checked first");
        let Ty::Tuple(items) = &spreading.ty else {
            return (None, false, false);
        };
        let (slot, items, next) = (spreading.slot, items.clone(), spreading.next);
        spreading.next += 1;
        let item_ty = items[next].clone();
        if !item_ty.fits_converting(&param.ty) {
            self.report(Diagnostic::error(
                format!(
                    "item {next} of this list is {}, but {} is `{}`",
                    item_ty.with_article(),
                    param_name(param, 0),
                    param.ty
                ),
                span,
            ));
            return (None, false, false);
        }
        let Some(slot) = slot else {
            return (None, false, false);
        };
        let list = self.load(slot, span);
        let position = i64::try_from(next).expect("fewer than 2 ** 63 items");
        let index = self.add(NodeKind::Const(Value::Int(Int::from(position))), span);
        let node = self.add(NodeKind::Index(Sequence::List, list, index), span);
        (Some(self.slot(node)), true, false)
    }

    /// Notes, if a lambda's body is being checked on trial, that the
    /// expression at `span` is wanted as a `wanted`: if it is a parameter
    /// whose type nothing gave, and this is its first use, that is its
    /// type.
    pub(crate) fn note_use(&mut self, span: Span, wanted: &Ty) {
        let Some(probe) = &mut self.probe else {
            return;
        };
        if matches!(wanted, Ty::Error | Ty::Never) {
            return;
        }
        let Some(read) = self.reads.get(&span.range) else {
            return;
        };
        if let Some(param) = probe
            .params
            .iter_mut()
            .find(|(_, binding, ty)| *binding == read.binding && ty.is_none())
        {
            param.2 = Some(wanted.widen());
        }
    }

    /// Checks that an argument, `typed`, written as `arg` at `span`, fits
    /// `param`. An object written out with a field the parameter's type
    /// lacks is most likely a typo, and is reported. Returns whether it is
    /// right.
    fn check_arg(&mut self, param: &ParamTy, typed: &Typed, arg: &Arg, span: Span) -> bool {
        if typed.ty == Ty::Error {
            self.note_use(span, &param.ty);
            return false;
        }
        let value = match arg {
            Arg::Positional(expr) => Some(expr.clone()),
            Arg::Named(named) => named.value(),
            Arg::Spread(_) => None,
        };
        if let (Some(Expr::Block(block)), Ty::Object(written)) = (&value, &typed.ty)
            && let Some(expected) = object_members(&param.ty)
        {
            for (name, _) in written.fields() {
                if expected.iter().any(|object| object.field(name).is_some()) {
                    continue;
                }
                let field_span = block
                    .statements()
                    .find_map(|statement| match statement {
                        Stmt::Binding(binding) => {
                            let found = binding.name()?;
                            (found.text()?.as_str() == &**name).then(|| self.span(found.syntax()))
                        }
                        _ => None,
                    })
                    .unwrap_or(span);
                let names = expected
                    .iter()
                    .flat_map(|object| object.fields().iter().map(|(name, _)| &**name));
                let mut diagnostic = Diagnostic::error(
                    format!(
                        "{} is not a field of {}, so it is most likely a typo",
                        quoted(name),
                        param_name(param, 0)
                    ),
                    field_span,
                )
                .with_note(format!("{} is `{}`", param_name(param, 0), param.ty))
                .with_note(
                    "an object written out in a call would lose the field, so it is reported",
                );
                if let Some(similar) = similar(name, names) {
                    diagnostic = diagnostic.with_possible_suggestion(
                        format!("a field with a similar name exists: {}", quoted(similar)),
                        field_span,
                        name::display(similar),
                    );
                }
                self.report(diagnostic);
                return false;
            }
        }
        if typed.ty.fits_converting(&param.ty) {
            return true;
        }
        let diagnostic = Diagnostic::error(
            format!(
                "this is {}, but {} is `{}`",
                typed.ty.with_article(),
                param_name(param, 0),
                param.ty
            ),
            span,
        )
        .with_primary_label(format!("this is {}", typed.ty.with_article()));
        self.report(self.blame(diagnostic, &[span]));
        false
    }
}

/// A list spread among a call's arguments: its slot and type, and, for a
/// tuple, which of its items the next parameter it fills takes.
struct Spreading {
    slot: Option<SlotAt>,
    ty: Ty,
    next: usize,
}

/// The object types `ty` is, if every member of it is one.
fn object_members(ty: &Ty) -> Option<Vec<Arc<ObjectTy>>> {
    ty.members()
        .iter()
        .map(|member| match member {
            Ty::Object(object) => Some(object.clone()),
            _ => None,
        })
        .collect()
}

/// How diagnostics name parameter `index`, `param`.
fn param_name(param: &ParamTy, index: usize) -> String {
    match &param.name {
        Some(name) => format!("the parameter {}", quoted(name)),
        None => format!("parameter {}", index + 1),
    }
}

/// `names` joined as a list in a sentence: "a, b and c".
fn join_names(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [only] => only.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// How to convert any value that fits `ty` to exactly `ty`, whatever its
/// own type: `None` if no value ever needs converting, because `ty` holds
/// no floats and no objects.
pub(crate) fn full_coercion(ty: &Ty) -> Option<Coercion> {
    match ty {
        Ty::Float => Some(Coercion::Float),
        Ty::Object(object) => {
            let fields = object
                .fields()
                .iter()
                .map(|(_, field)| full_coercion(field).map(Arc::new))
                .collect();
            Some(Coercion::Object {
                shape: Arc::new(object.shape()),
                fields,
            })
        }
        Ty::List(element) => full_coercion(element).map(|item| Coercion::List(Arc::new(item))),
        Ty::Tuple(items) => {
            let items: Vec<Option<Arc<Coercion>>> = items
                .iter()
                .map(|item| full_coercion(item).map(Arc::new))
                .collect();
            items
                .iter()
                .any(Option::is_some)
                .then_some(Coercion::Tuple(items))
        }
        Ty::Union(members) => {
            let takes_ints = Ty::Int.fits(ty);
            let mut coercions: Vec<Coercion> = members
                .iter()
                .filter(|member| !(takes_ints && **member == Ty::Float))
                .filter_map(full_coercion)
                .collect();
            match coercions.len() {
                0 => None,
                1 => coercions.pop(),
                _ => Some(Coercion::Union(coercions)),
            }
        }
        _ => None,
    }
}
