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
//! A lambda's parameter takes its type from where the lambda is given,
//! otherwise from its first use. A lambda with a parameter that neither
//! decides is checked at each call instead: see [`crate::generic`].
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
//! A call converts its arguments too, to the parameters' types it sees,
//! since a generic definition's body cannot: see [`crate::infer`].

use std::collections::HashMap;
use std::sync::Arc;

use gcsl2_diagnostics::{Diagnostic, Span, TextRange};
use gcsl2_runtime::ir::{BodyId, ExitKind, ListNode, ListSource, NodeKind};
use gcsl2_runtime::{Int, Sequence, Value};
use gcsl2_syntax::ast::{
    Arg, Assignment, BlockExpr, CallExpr, Expr, FnDef, LambdaExpr, ParamList, Pattern, ReturnExpr,
    Stmt,
};
use gcsl2_syntax::green::GreenRef;
use gcsl2_syntax::name;

use crate::block::{BindingId, BindingInfo};
use crate::control::LoopContext;
use crate::expr::quoted;
use crate::suggest::similar;
use crate::ty::{FnTy, ObjectTy, ParamTy, Throws};
use crate::{Checker, Definition, SlotAt, Ty, Typed, UnitId};

/// How many definitions can be checked one inside another, each first used
/// in the one before it, before it is reported. Instances of lambdas being
/// checked count too: see [`Checker::nesting`].
pub(crate) const MAX_NESTED_DEFINITIONS: usize = 64;

/// Identifies a definition.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub(crate) struct DefId(pub(crate) usize);

/// A definition, `fn name(…) { … }`.
#[derive(Clone)]
pub(crate) struct Def {
    /// Where its `fn` is written.
    syntax: crate::Place,
    /// Whether the errors it throws are written, as in `fn f() throws
    /// Error::NotFound { … }`, so that it keeps them.
    throws_written: bool,
    /// Where the errors it is written to throw are, once it is checked,
    /// and the top-level definition what it reported was reported in.
    throws_at: Option<(Span, Option<DefId>)>,
    /// Who supplies its body, if it is an `extern fn`.
    pub(crate) provider: Option<crate::operation::Provider>,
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
    pub(crate) state: DefState,
    /// The bindings from outside it that its body read.
    pub(crate) reads: Vec<OuterRead>,
    /// Whether it is attached to a type of its name, declared beside it,
    /// which its name names.
    attached: bool,
    /// What it is a method of, if it is one.
    pub(crate) owner: Option<Owner>,
    /// The file it is written in: a method of the prelude, or a
    /// definition of another file of its unit, is checked where it is
    /// first used, in another file.
    file: gcsl2_diagnostics::FileId,
    /// The unit whose scope its block's is, if it is declared at a unit's
    /// top level: its chain is put on the stack to check it.
    unit: Option<crate::module::UnitId>,
    /// Where its `fn` is, by which `def_at` finds it, unless it is a
    /// method.
    at: Option<Span>,
    /// Which of the three forms of definition it is.
    pub(crate) form: DefForm,
    /// For a definition of a kind, once its kind is found, what the kind
    /// gives its definitions: see [`KindBody`].
    pub(crate) kind: Option<Arc<KindBody>>,
    /// For a definition of a kind, whether its body is ordered: as written,
    /// or as its kind's body parameter is.
    pub(crate) body_ordered: bool,
    /// Whether it is a function in an object: declared in an object block,
    /// not a part of a dotted declaration nor an `extern fn`, so that it
    /// reads its block's fields through the object it is called on. See
    /// [`Checker::def_ref`].
    pub(crate) in_object: bool,
}

/// What a kind says of its definitions, through its body parameter: the
/// type of the body each is given as, and so whether it is ordered and
/// what it gives.
#[derive(Debug)]
pub(crate) struct KindBody {
    /// The kind's name.
    pub(crate) name: Arc<str>,
    /// The type of its body parameter, a callable of no arguments.
    pub(crate) ty: Arc<FnTy>,
    /// What a definition's body must give: the result of `ty`, with the
    /// kind's type parameters at their bounds.
    pub(crate) gives: Ty,
    /// Where its body parameter is written.
    pub(crate) param: Span,
    /// Whether calling the kind is ordered: its own `->`.
    pub(crate) ordered: bool,
    /// For a kind keyed on an enum, the member the definition is of, which
    /// its kind is given after its name.
    pub(crate) member: Option<Ty>,
}

/// What a definition is: a function, a kind, or a definition written with
/// its kind. A kind is a function too, called with a definition's name and
/// its body; a definition of a kind is named by its kinded key, as
/// `test@boots`, and is not a field.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum DefForm {
    /// `fn name(…) { … }`.
    Function,
    /// `defkind name(…) { … }`.
    Kind,
    /// `test boots(…) { … }`.
    Kinded {
        /// The kind's name, as written in its head.
        kind: Arc<str>,
    },
}

impl Def {
    /// The file it is written in.
    pub(crate) fn file(&self) -> gcsl2_diagnostics::FileId {
        self.file
    }

    /// Whether it is attached to a type of its name declared beside it: a
    /// function the type's calls call, or a kind keyed on the enum.
    pub(crate) fn is_attached(&self) -> bool {
        self.attached
    }

    /// Whether it is a definition written with its kind.
    pub(crate) fn is_kinded(&self) -> bool {
        matches!(self.form, DefForm::Kinded { .. })
    }

    /// Whether it is declared at a unit's top level, as a method of an
    /// `impl` or a trait written there is: what can be checked alone, from
    /// what the program declares.
    pub(crate) fn is_top_level(&self) -> bool {
        self.unit.is_some()
    }

    /// The binding of its name.
    pub(crate) fn binding(&self) -> BindingId {
        self.binding
    }

    /// The unit at whose top level it is declared, if it is.
    pub(crate) fn unit(&self) -> Option<crate::module::UnitId> {
        self.unit
    }

    /// Its type, once it is checked, unless it is wrong in a way that
    /// leaves it unknown.
    pub(crate) fn checked_type(&self) -> Option<Arc<FnTy>> {
        match &self.state {
            DefState::Checked { ty, .. } => Some(ty.clone()),
            DefState::Failed { ty } => ty.clone(),
            DefState::Unchecked | DefState::Checking { .. } => None,
        }
    }
}

/// What a method belongs to.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum Owner {
    /// The `impl` block numbered `index`: a method, or, if `is_static` is
    /// set, a `static fn`, which is not called on a value.
    Impl { index: usize, is_static: bool },
    /// The trait declared by the type declaration with this identity: a
    /// default method.
    Trait(crate::ty::DeclId),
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
        body: DefBody,
        ty: Arc<FnTy>,
    },
    /// Checked, and wrong. Its type, if it is known, lets uses of it be
    /// checked without reporting it again.
    Failed {
        ty: Option<Arc<FnTy>>,
    },
}

/// Where a checked definition's body is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum DefBody {
    /// A body this computation built.
    Built(BodyId),
    /// A body checked alone, in a fragment of its own, which the program
    /// is linked with: the global that holds a function of it. See
    /// [`Checker::take_answer`].
    Answered(gcsl2_runtime::ir::GlobalId),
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
#[derive(Clone)]
pub(crate) struct Callable {
    /// The index of the scope of its parameters: bindings in the scopes
    /// below it are from outside it.
    pub(crate) scope: usize,
    reads: Vec<OuterRead>,
    /// The bindings from outside it that it can change, if it runs in
    /// place: it is a lambda given to a call-only parameter.
    changes: Vec<BindingId>,
    /// Whether it runs in place.
    in_place: bool,
    /// Whether it is a definition, rather than a lambda.
    def: bool,
    /// For a definition in an object block, the object it is called on.
    this: Option<This>,
    /// Whether it is a `static fn`, which has no `this`.
    static_fn: bool,
    /// Whether it is not a callable but a `try` or its `catch`, which runs
    /// where it is written but cannot change the bindings around it.
    pub(crate) barrier: bool,
    /// Whether it is a `try`'s body, whose errors its `catch` handles.
    pub(crate) catches: bool,
    /// For a definition or lambda, its parameters' bindings, in order, and
    /// the hidden states of its call-only ones: a call of one throws what
    /// its argument throws.
    pub(crate) params: Vec<(BindingId, usize)>,
    /// The definition it is, if it is one.
    pub(crate) def_id: Option<DefId>,
}

impl Callable {
    /// The code of a `try` or its `catch`, whose bindings are in scope
    /// `scope` and above. A `try`'s body `catches`.
    pub(crate) fn barrier(scope: usize, catches: bool) -> Self {
        Self {
            scope,
            reads: Vec::new(),
            changes: Vec::new(),
            in_place: false,
            def: false,
            this: None,
            static_fn: false,
            barrier: true,
            catches,
            params: Vec::new(),
            def_id: None,
        }
    }
}

/// The object a function in an object is called on, as its body sees it.
#[derive(Clone)]
pub(crate) struct This {
    /// The scope of the object block it is defined in.
    scope: usize,
    /// The slot holding the object.
    slot: SlotAt,
    /// The object's type: the block's fields above the definition,
    /// widened, since a copy of the object may have replaced them.
    ty: Ty,
}

/// What a callable's body is.
#[derive(Clone)]
pub(crate) enum BodySyntax {
    /// A definition's block.
    Block(BlockExpr),
    /// A lambda's body, a block or an expression, or a trailing block.
    Expr(Expr),
    /// A lambda's body that is an assignment, which acts as a block that
    /// holds only it: `x => total += x` is `x => { total += x }`.
    Assignment(Assignment),
    /// An `extern fn`'s, which has none: its host's operation. See
    /// [`operation`](crate::operation).
    Operation(FnDef),
    /// A definition of a kind's, which calls its kind with its name and a
    /// callable of its block: see [`crate::kinds`].
    Kinded(FnDef),
}

impl This {
    /// The value a method in an `impl` block or a trait is called on, of
    /// type `ty`, in `slot`. It belongs to no object block.
    fn method(slot: SlotAt, ty: Ty) -> Self {
        Self {
            scope: usize::MAX,
            slot,
            ty,
        }
    }
}

impl BodySyntax {
    pub(crate) fn syntax(&self) -> &gcsl2_syntax::SyntaxNode {
        match self {
            BodySyntax::Block(block) => block.syntax(),
            BodySyntax::Expr(expr) => expr.syntax(),
            BodySyntax::Assignment(assignment) => assignment.syntax(),
            BodySyntax::Operation(def) | BodySyntax::Kinded(def) => def.syntax(),
        }
    }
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
pub(crate) struct FunctionSpec {
    pub(crate) params: Option<ParamList>,
    /// The parameters' types where it is given, for a lambda.
    pub(crate) expected: Option<Arc<FnTy>>,
    /// The result's type, if it is written.
    pub(crate) result: Option<gcsl2_syntax::ast::TypeExpr>,
    pub(crate) ordered: bool,
    pub(crate) body: BodySyntax,
    /// The definition it is, if it is one.
    pub(crate) def: Option<DefId>,
    /// For a lambda, the types its parameters' first uses want, found on
    /// trial, by parameter.
    pub(crate) inferred: Vec<Option<Ty>>,
    /// Whether a parameter that nothing gives a type to is wrong: on trial,
    /// to find the types their first uses want, and when a lambda checked
    /// at each call is checked once where it is made.
    pub(crate) probing: bool,
    /// For a definition in an object block, the scope of the block.
    pub(crate) method: Option<usize>,
    /// For a method in an `impl` block or a trait, the type of `this`, the
    /// value it is called on, which is its first input.
    pub(crate) receiver: Option<Ty>,
    /// Whether it is a `static fn`, which has no `this`.
    pub(crate) static_fn: bool,
    /// For a lambda given to a call-only parameter that changes bindings
    /// from outside it, those bindings, with their types at its start.
    /// Their values are its last input, and it gives their new ones with
    /// its result.
    pub(crate) carried: Vec<(BindingId, Ty)>,
    /// For a generic definition, its type parameters.
    pub(crate) type_params: Option<gcsl2_syntax::ast::TypeParamList>,
    /// For a definition, the errors it is written to throw, if they are.
    pub(crate) throws: Option<gcsl2_syntax::ast::ThrowsClause>,
    pub(crate) span: Span,
}

/// A parameter, matched with what a call gives it.
pub(crate) enum Given {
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
    /// How many definitions there were.
    count: usize,
    /// How long the log of their changes was.
    log: usize,
    /// How many calls between them were known.
    calls: usize,
}

/// A call that one definition's body makes of another.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(crate) struct DefCall {
    /// When it was found: calls are visited in this order.
    seq: u64,
    caller: DefId,
    callee: DefId,
    /// Whether it is in a `try`'s body, whose `catch` handles what the
    /// callee was known to throw when it was found, but not what it is
    /// found to throw after, in mutual recursion.
    caught: bool,
}

/// A definition's state as it was before a change made on trial.
pub(crate) struct DefLogged {
    id: DefId,
    state: DefState,
    reads: Vec<OuterRead>,
}

impl Checker<'_> {
    /// Where checking definitions has got to. Going back costs only as
    /// much as what changed since, not as much as every definition.
    pub(crate) fn defs_checkpoint(&self) -> DefsCheckpoint {
        DefsCheckpoint {
            count: self.defs.len(),
            log: self.trials.defs.len(),
            calls: self.def_calls.len(),
        }
    }

    /// Goes back to `checkpoint`.
    pub(crate) fn restore_defs(&mut self, checkpoint: DefsCheckpoint) {
        let count = checkpoint.count;
        for (index, def) in self.defs.added_from(count) {
            if let Some(at) = &def.at
                && self.def_at.get(at) == Some(&DefId(index))
            {
                self.def_at.forget(at);
            }
        }
        self.defs.truncate(count);
        // Latest first, so that each definition ends with the state it had
        // before its first change.
        while self.trials.defs.len() > checkpoint.log {
            let logged = self
                .trials
                .defs
                .pop()
                .expect("longer than the checkpoint's");
            if let Some(def) = self.defs.get_mut(logged.id.0) {
                def.state = logged.state;
                def.reads = logged.reads;
                self.changed_defs.push(logged.id);
            }
        }
        // A call of a definition made since was found since.
        for call in self.def_calls.split_off(checkpoint.calls) {
            if call.caller.0 < count && call.callee.0 < count {
                self.def_calls.push(call);
                continue;
            }
            self.def_call_set
                .remove(&(call.caller, call.callee, call.caught));
            for end in [call.caller, call.callee] {
                let Some(calls) = self.calls_of.get_mut(&end) else {
                    continue;
                };
                if let Some(at) = calls.iter().rposition(|made| *made == call) {
                    calls.remove(at);
                }
            }
        }
    }

    /// Records that definition `id`'s state is about to change: for
    /// [`propagate_throws`](Self::propagate_throws), and, if code is being
    /// checked on trial, so that the change can be undone.
    fn log_def(&mut self, id: DefId) {
        self.changed_defs.push(id);
        if self.trials.active() {
            let def = &self.defs[id.0];
            self.trials.defs.push(DefLogged {
                id,
                state: def.state.clone(),
                reads: def.reads.clone(),
            });
        }
    }

    /// Declares the definitions among a block's `statements`, so that they
    /// can be used anywhere in it.
    pub(crate) fn declare_definitions(&mut self, statements: &[Stmt]) {
        self.declare_definitions_in(statements, None);
    }

    /// Declares the definitions among `statements`, as
    /// [`declare_definitions`](Self::declare_definitions) does, each in
    /// the file `files` pairs with it, if they are a unit's. A definition
    /// declared with `let` is not a field, and, at a unit's top level, is
    /// private to its file.
    pub(crate) fn declare_definitions_in(
        &mut self,
        statements: &[Stmt],
        files: Option<&[gcsl2_diagnostics::FileId]>,
    ) {
        let object = statements.iter().any(|statement| match statement {
            Stmt::Binding(binding) => {
                binding.let_token().is_none()
                    && (binding.name().is_some()
                        || binding.key().is_some()
                        || binding.computed().is_some()
                        || binding.prefix().is_some())
            }
            Stmt::Spread(_) => true,
            Stmt::Import(import) => import.is_export(),
            _ => false,
        });
        // A directory's scope is an object block whatever it declares:
        // see `declare_units`.
        self.scopes.current().object |= object;
        let object = self.scopes.current().object;
        let mut declared: HashMap<(Option<gcsl2_diagnostics::FileId>, Arc<str>), Span> =
            HashMap::new();
        for (index, statement) in statements.iter().enumerate() {
            let (def, form) = match statement {
                Stmt::FnDef(def) => (def.clone(), DefForm::Function),
                Stmt::KindDef(def) => {
                    if let Some(prefix) = def.prefix() {
                        if let Some(files) = files {
                            self.switch_file(files[index]);
                        }
                        self.report(
                            Diagnostic::error(
                                "a kind's name is a single name",
                                self.span(prefix.syntax()),
                            )
                            .with_note("its definitions are named by it, as in `test@boots`"),
                        );
                        continue;
                    }
                    (def.definition(), DefForm::Kind)
                }
                Stmt::KindedDef(def) => {
                    if let Some(files) = files {
                        self.switch_file(files[index]);
                    }
                    let Some(form) = self.kinded_form(def) else {
                        continue;
                    };
                    (def.definition(), form)
                }
                _ => continue,
            };
            let def = &def;
            if let Some(files) = files {
                self.switch_file(files[index]);
            }
            if let Some(computed) = def.computed() {
                self.not_built(computed.syntax(), "computed definition names");
                continue;
            }
            if def.extern_token().is_some() {
                self.check_extern_placed(def.syntax(), "an `extern fn`");
            }
            if let Some(word) = def.static_token() {
                self.report(
                    Diagnostic::error(
                        "a `static fn` belongs in an `impl` block",
                        Span::new(self.file, word.text_range()),
                    )
                    .with_note("a `static fn` belongs to a type, as in `impl Version { static fn parse(text: String): Version { … } }`")
                    .with_suggestion(
                        "remove `static`",
                        Span::new(
                            self.file,
                            TextRange::new(
                                word.text_range().start(),
                                def.fn_token().map_or(word.text_range().end(), |token| token.text_range().start()),
                            ),
                        ),
                        "",
                    ),
                );
            }
            let Some(name_node) = def.name() else {
                continue;
            };
            let Some(name) = name_node.text() else {
                continue;
            };
            let name_span = self.span(name_node.syntax());
            // A part of a dotted declaration is not a name of its own: it
            // is named by its whole dotted name, which no name can be, and
            // becomes a field of an object where it is written. See
            // `crate::dotted`.
            if let Some(dotted) = crate::dotted::dotted_names(statement) {
                let full: Arc<str> = dotted
                    .names
                    .iter()
                    .map(|name| &**name)
                    .collect::<Vec<_>>()
                    .join(".")
                    .into();
                self.declare_dotted_def(def, full, name_span);
                continue;
            }
            // A definition of a kind is named by its kinded key, its
            // dotted name whole.
            let name: Arc<str> = match def.as_kinded().and_then(|kinded| kinded.key()) {
                Some(key) => key.into(),
                None if def.as_kinded().is_some() => continue,
                None => name.into(),
            };
            let private = def.let_token().is_some();
            // Private definitions of one name in different files of a unit
            // are different definitions; a private one and a public one in
            // another file clash.
            let key = (
                (private && files.is_some()).then_some(name_span.file),
                name.clone(),
            );
            let first = declared.get(&key).copied().or_else(|| {
                files?;
                declared
                    .iter()
                    .find(|((file, other), span)| {
                        *other == name
                            && file.is_some() != key.0.is_some()
                            && span.file != name_span.file
                    })
                    .map(|(_, span)| *span)
            });
            if let Some(first) = first {
                let diagnostic = if first.file == name_span.file {
                    Diagnostic::error(format!("{} is defined twice", quoted(&name)), name_span)
                        .with_label(first, "first defined here")
                } else {
                    self.declared_twice("the definition", &name, name_span, first)
                };
                self.report(diagnostic);
                continue;
            }
            declared.insert(key, name_span);
            // A definition of a type's name declared beside it is attached
            // to the type: calling the type calls it.
            let type_binding = self
                .scopes
                .current()
                .names
                .get(&name)
                .copied()
                .filter(|id| {
                    matches!(
                        self.scopes.bindings[id.0].ty_binding,
                        Some(crate::named::TypeBinding::Decl(_))
                    )
                });
            // A kind of a type's name, declared beside it, is the kind keyed
            // on that enum, attached to it as a function of a type's name
            // is: its name stays the enum's.
            if form == DefForm::Kind
                && let Some(type_binding) = type_binding
                && !matches!(
                    &self.scopes.bindings[type_binding.0].ty_binding,
                    Some(crate::named::TypeBinding::Decl(enumerated))
                        if matches!(enumerated.kind, crate::ty::DefKind::Enum { .. })
                )
            {
                self.report(
                    Diagnostic::error(
                        format!("a kind of a type's name is keyed on it, but {} is not an enum", quoted(&name)),
                        name_span,
                    )
                    .with_note("a kind declared beside an enum, with its name, has a namespace of definitions for each of the enum's members"),
                );
                continue;
            }
            if let Some(type_binding) = type_binding {
                self.scopes.bindings[type_binding.0].attached = Some(DefId(self.defs.len()));
            } else if files.is_some()
                && let Some((outer, index)) = self.scopes.lookup(&name)
                && index >= crate::module::CHAIN_START
                && matches!(
                    self.scopes.bindings[outer.0].ty_binding,
                    Some(crate::named::TypeBinding::Decl(_))
                )
            {
                // A type of a directory above, which this hides.
                let declared = self.scopes.bindings[outer.0].name_span;
                let shown = quoted(&name);
                self.report(
                    Diagnostic::warning(format!("this hides the type {shown}"), name_span)
                        .with_label(declared, format!("the type {shown} is declared here, in another directory"))
                        .with_note(format!(
                            "a function of a type's name is attached to the type only in the directory the type is declared in; elsewhere it is an ordinary function, and {shown} names it there"
                        )),
                );
            }
            let binding = BindingId(self.scopes.bindings.len());
            let current = self.version(None, Ty::Error, name_span);
            self.scopes.bindings.push(BindingInfo {
                name: name.clone(),
                name_span,
                local: !object || private,
                mut_range: None,
                written: None,
                declared: Ty::Error,
                current,
                read: false,
                assigned: false,
                def: Some(DefId(self.defs.len())),
                call_only: None,
                ty_binding: None,
                attached: None,
            });
            self.note_binding(binding, false);
            let at = self.span(def.syntax());
            self.def_at.insert(at, DefId(self.defs.len()));
            let provider = def
                .extern_token()
                .map(|_| self.extern_provider(def.extern_provider()));
            let in_object = object && provider.is_none() && def.prefix().is_none();
            self.defs.push(Def {
                syntax: crate::Place::new(self.file, def.syntax()),
                throws_written: def.throws().is_some(),
                throws_at: None,
                provider,
                name: name.clone(),
                binding,
                scope: self.scopes.scopes.len() - 1,
                parent: self.builder.current_body(),
                depth: self.builder.depth(),
                narrowings: self.flow.narrowings.len(),
                state: DefState::Unchecked,
                reads: Vec::new(),
                attached: type_binding.is_some(),
                owner: None,
                file: self.file,
                unit: self.declaring_unit(),
                at: Some(at),
                form,
                kind: None,
                body_ordered: false,
                in_object,
            });
            self.found_def(def);
            if type_binding.is_none() {
                self.declare_name(name, binding, private);
            }
        }
    }

    /// What `def`, a definition written with its kind, is, from its head:
    /// the kind's name, or the member of the enum a kind is keyed on, as
    /// `Toolchain::C`. `None` if it is not declared.
    fn kinded_form(&mut self, def: &gcsl2_syntax::ast::KindedDef) -> Option<DefForm> {
        Some(DefForm::Kinded {
            kind: def.kind()?.text()?.into(),
        })
    }

    /// Declares `def`, a part of a dotted declaration, as `full`, its whole
    /// dotted name, whose last name is at `name_span`, without making a
    /// name refer to it.
    fn declare_dotted_def(&mut self, def: &FnDef, full: Arc<str>, name_span: Span) {
        let binding = BindingId(self.scopes.bindings.len());
        let current = self.version(None, Ty::Error, name_span);
        self.scopes.bindings.push(BindingInfo {
            name: full.clone(),
            name_span,
            local: true,
            mut_range: None,
            written: None,
            declared: Ty::Error,
            current,
            read: true,
            assigned: false,
            def: Some(DefId(self.defs.len())),
            call_only: None,
            ty_binding: None,
            attached: None,
        });
        self.note_binding(binding, false);
        let at = self.span(def.syntax());
        self.def_at.insert(at, DefId(self.defs.len()));
        let provider = def
            .extern_token()
            .map(|_| self.extern_provider(def.extern_provider()));
        self.defs.push(Def {
            syntax: crate::Place::new(self.file, def.syntax()),
            throws_written: def.throws().is_some(),
            throws_at: None,
            provider,
            name: full,
            binding,
            scope: self.scopes.scopes.len() - 1,
            parent: self.builder.current_body(),
            depth: self.builder.depth(),
            narrowings: self.flow.narrowings.len(),
            state: DefState::Unchecked,
            reads: Vec::new(),
            attached: false,
            owner: None,
            file: self.file,
            unit: self.declaring_unit(),
            at: Some(at),
            form: DefForm::Function,
            kind: None,
            body_ordered: false,
            in_object: false,
        });
        self.found_def(def);
    }

    /// The function a part of a dotted declaration, definition `id`
    /// written at `span`, gives: a plain function, called on no object.
    pub(crate) fn dotted_def_value(&mut self, id: DefId, span: Span) -> Typed {
        let Some((body, ty)) = self.ensure_checked(id, Some(span)) else {
            return Typed::ERROR;
        };
        self.verify_reads(id);
        let node = self.def_function(id, body, None, span);
        Typed::new(node, Ty::Function(ty))
    }

    /// `fn name(…) { … }` where it is declared: checks it if nothing used
    /// it before, and otherwise makes sure that what it read is still what
    /// it would read here.
    pub(crate) fn fn_def_statement(&mut self, def: &FnDef) {
        let Some(&id) = self.def_at.get(&self.span(def.syntax())) else {
            // A definition that is not declared, because it is wrong, is
            // still checked for its own errors.
            return;
        };
        let checked = self.ensure_checked(id, None);
        let binding = self.defs[id.0].binding;
        let name = self.defs[id.0].name.clone();
        let attached = self.defs[id.0].attached;
        let private = def.let_token().is_some();
        if !attached {
            self.insert_name(name.clone(), binding, private);
        }
        self.verify_reads(id);
        // A definition in an object block is a field of its object, unless
        // it is attached to a type, which is, or private. A definition of
        // another kind is not a field, but its block's object holds it, even
        // where the block declares no fields.
        let kinded = self.defs[id.0].is_kinded();
        if (self.scopes.current().object || kinded) && !attached && !private {
            let name_span = self.scopes.bindings[binding.0].name_span;
            let (slot, ty) = match checked {
                Some((body, ty)) => {
                    let kind = match body {
                        DefBody::Built(body) => NodeKind::Closure {
                            body,
                            up: 0,
                            name: name.clone(),
                            this: None,
                        },
                        DefBody::Answered(global) => NodeKind::Global(global),
                    };
                    let node = self.add(kind, name_span);
                    (Some(self.slot(node)), Ty::Function(ty))
                }
                None => (None, Ty::Error),
            };
            let version = self.version(slot, ty.clone(), name_span);
            let info = &mut self.scopes.bindings[binding.0];
            info.current = version;
            info.declared = ty;
            info.read = true;
            if kinded {
                self.add_definition(name, binding, name_span);
            } else {
                self.add_field(name, binding, name_span);
            }
        }
    }

    /// Reports each binding definition `id`'s body read that, where it is
    /// declared, has another value, or that its name no longer means.
    pub(crate) fn verify_reads(&mut self, id: DefId) {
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
    pub(crate) fn ensure_checked(
        &mut self,
        id: DefId,
        used: Option<Span>,
    ) -> Option<(DefBody, Arc<FnTy>)> {
        if let Some(at) = used {
            match self.defs[id.0].provider {
                Some(provider @ crate::operation::Provider::Host) => {
                    let binding = self.defs[id.0].binding;
                    self.note_extern_use(crate::ExternKind::Fn, binding, at);
                    self.operation_used = Some((at, provider));
                }
                Some(provider @ crate::operation::Provider::Builtin) => {
                    self.operation_used = Some((at, provider));
                }
                _ => {}
            }
        }
        match self.defs[id.0].state.clone() {
            DefState::Checked { body, ty } => Some((body, ty)),
            DefState::Failed { .. } => None,
            DefState::Checking { body, signature } => match signature {
                Some(ty) => Some((DefBody::Built(body), ty)),
                None => {
                    // Reported in whichever top-level definition of the
                    // cycle is checked second, which depends on where
                    // checking started: one checked alone cannot say.
                    // A group's computation checks its members in the
                    // order they are declared, so it can.
                    if self.answering
                        && self.defs[id.0].is_top_level()
                        && self.checking_definition() != Some(id)
                        && !self.group.contains(&id)
                    {
                        self.unanswerable = true;
                    }
                    let name = quoted(&self.defs[id.0].name);
                    let span = used.unwrap_or_else(|| {
                        Span::new(self.file, self.defs[id.0].syntax.span().range)
                    });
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
                if self.nesting() >= MAX_NESTED_DEFINITIONS {
                    self.too_deep_here();
                    let span = used.unwrap_or_else(|| {
                        Span::new(self.file, self.defs[id.0].syntax.span().range)
                    });
                    self.report(
                        Diagnostic::error(
                            "too many definitions are used before they are declared, each by the one before",
                            span,
                        )
                        .with_help("declare definitions before the code that uses them"),
                    );
                    self.log_def(id);
                    self.defs[id.0].state = DefState::Failed { ty: None };
                    return None;
                }
                if self.take_answer(id) {
                    return match &self.defs[id.0].state {
                        DefState::Checked { body, ty } => Some((*body, ty.clone())),
                        _ => None,
                    };
                }
                self.check_definition(id)
            }
        }
    }

    /// Takes top-level definition `id` from its answer, checked alone, if
    /// this computation was given answers and has one it can take, rather
    /// than checking it: whether it took one. It ends as checking it here
    /// would have left it: the other top-level definitions its computation
    /// checked are taken too, after it, as checking it would check them;
    /// its type is its binding's; and its body, a fragment of its own, is
    /// read through a global, which the program is linked with. Taken on
    /// trial, it is undone as a definition checked on trial is.
    ///
    /// A computation that checks the program reports what is reported in
    /// it, and notes the bindings it read and what it found of how they
    /// are used. One that answers for another definition does not: those
    /// are the answer's own, which the program takes too, since this one
    /// lists it among the definitions it checked.
    ///
    /// If its answers stop giving answers, the computation gives up: it
    /// takes this definition, and every other top-level one it meets, as
    /// wrong, without reporting it or checking it, and gives no answer.
    pub(crate) fn take_answer(&mut self, id: DefId) -> bool {
        if id.0 >= self.declared_defs || !self.defs[id.0].is_top_level() || self.group.contains(&id)
        {
            return false;
        }
        let Some(answers) = self.answers else {
            return false;
        };
        let answer = if self.stopped {
            Err(crate::Stopped)
        } else {
            answers.answer(crate::Definition(id.0))
        };
        let answer = match answer {
            Ok(Some(answer)) => answer,
            Ok(None) => return false,
            Err(crate::Stopped) => {
                self.stopped = true;
                self.log_def(id);
                self.defs[id.0].state = DefState::Failed { ty: None };
                let binding = self.defs[id.0].binding;
                self.scopes.bindings[binding.0].declared = Ty::Error;
                self.scopes.bindings[binding.0].current.ty = Ty::Error;
                return true;
            }
        };
        if !answer.takeable(self.entry_file.is_some()) {
            return false;
        }
        let state = match &answer.result {
            Ok(ty) => {
                let global = self.builder.external_global();
                self.linked.insert(global, (id, answer.clone()));
                DefState::Checked {
                    body: DefBody::Answered(global),
                    ty: ty.clone(),
                }
            }
            Err(ty) => DefState::Failed { ty: ty.clone() },
        };
        let ty = match &answer.result {
            Ok(ty) | Err(Some(ty)) => Ty::Function(ty.clone()),
            Err(None) => Ty::Error,
        };
        self.log_def(id);
        let def = &mut self.defs[id.0];
        def.state = state;
        def.reads = answer.reads.clone();
        let binding = def.binding;
        self.scopes.bindings[binding.0].declared = ty.clone();
        self.scopes.bindings[binding.0].current.ty = ty;
        // Once it is taken, so that one that calls it back finds it so.
        for &other in &answer.checked {
            if matches!(self.defs[other.0].state, DefState::Unchecked) {
                self.ensure_checked(other, None);
            }
        }
        if self.answering {
            self.checked_top_level.push(id);
            self.propagate_throws();
            return true;
        }
        self.note_field_links(&answer.links);
        // An expression nested too deeply to check is reported once in a
        // program.
        let reported_too_deep = self.too_deep;
        self.too_deep |= answer.too_deep.is_some();
        for (index, diagnostic) in answer.diagnostics.iter().enumerate() {
            if reported_too_deep && answer.too_deep == Some(index) {
                continue;
            }
            self.report(diagnostic.clone());
        }
        for &(id, read, assigned, current_read) in &answer.flags {
            let binding = &mut self.scopes.bindings[id.0];
            binding.read |= read;
            binding.assigned |= assigned;
            binding.current.read |= current_read;
        }
        self.excused.extend(answer.excused.iter().copied());
        let definition = self.checking_definition();
        self.extern_uses.extend(
            answer
                .externs
                .iter()
                .map(|found| (definition, found.clone())),
        );
        for (mention, at) in &answer.mentions {
            self.mentions.entry(*mention).or_insert(*at);
        }
        // What it learned, as what it reports, is the program's too.
        if let Some(recorder) = &mut self.recorder
            && let Some(facts) = answer.facts()
        {
            recorder.taken.insert(id.0, facts.clone());
        }
        self.propagate_throws();
        true
    }

    /// The unit whose top level a definition declared here is declared
    /// at, if it is: a unit's on the chain, or the prelude's, whose scope
    /// is around every chain.
    fn declaring_unit(&self) -> Option<crate::module::UnitId> {
        let index = self.scopes.scopes.len() - 1;
        if self.in_prelude && index == self.file_scope {
            return self.modules.prelude();
        }
        self.unit_at(index)
    }

    /// Checks definition `id` as if where it is declared: in its block's
    /// scope and body, with what is known where its block begins.
    pub(crate) fn check_definition(&mut self, id: DefId) -> Option<(DefBody, Arc<FnTy>)> {
        if self.answering
            && self.defs[id.0].unit.is_some_and(|unit| {
                !self.taken_units.is_empty() && self.taken_units.contains(&unit)
            })
        {
            // One of a unit taken from its answer, which has none of its
            // own: it reads the unit's bindings as they are where it is
            // declared, which only checking the unit's statements gives.
            self.unanswerable = true;
            self.log_def(id);
            self.defs[id.0].state = DefState::Failed { ty: None };
            return None;
        }
        let syntax = self.def_syntax(id);
        let def = &self.defs[id.0];
        // An `extern fn`'s body is its host's: see `crate::operation`. A
        // definition without a body has been reported by the parser.
        let body = if syntax.extern_token().is_some() {
            BodySyntax::Operation(syntax.clone())
        } else if let Some(body) = syntax.body() {
            BodySyntax::Block(body)
        } else {
            self.log_def(id);
            self.defs[id.0].state = DefState::Failed { ty: None };
            return None;
        };
        let (scope, narrowings) = (def.scope, def.narrowings);
        let parent = self.def_parent(id);
        let owner = def.owner.clone();
        let def_file = def.file;
        // One declared at a unit's top level, used from another unit, is
        // checked in its own unit's chain.
        let entered = match def.unit {
            Some(unit) if self.unit_at(scope) != Some(unit) => Some(self.enter_chain(unit)),
            _ => None,
        };
        let file = self.switch_file(def_file);
        // One of another unit, or of the prelude, is built in its own
        // fragment, from that fragment's root, which is its parent.
        let root = self.builder.root_of(parent);
        let fragment = (root != self.builder.current_root()).then(|| {
            debug_assert_eq!(root, parent, "a definition of another unit is top-level");
            self.builder.open_only(vec![root])
        });
        // What the code that first used it sees is hidden from it.
        let suspended = self.builder.suspend_to(parent);
        let mut hidden_scopes = self.scopes.scopes.split_off(scope + 1);
        let below = (scope + 1).saturating_sub(crate::module::CHAIN_START);
        let hidden_units = self.unit_stack.split_off(below.min(self.unit_stack.len()));
        // A unit hidden keeps its scope, as any unit off the stack does,
        // where a name read through an import of it is found.
        let hidden_blocks = hidden_scopes.split_off(hidden_units.len());
        for (unit, scope) in hidden_units.iter().zip(hidden_scopes) {
            self.units[unit.index()].scope = Some(scope);
        }
        let hidden_narrowings = self
            .flow
            .narrowings
            .split_off(narrowings.min(self.flow.narrowings.len()));
        let loops = std::mem::take(&mut self.flow.loops);
        let callables = std::mem::take(&mut self.callables);
        let declaring = self.declaring.take();
        let control = std::mem::take(&mut self.flow.control);
        self.on_demand.push(id);
        // A method sees its `impl`'s or its trait's type parameters, and
        // `This`.
        let receiver = owner.clone().map(|owner| self.enter_owner(owner));
        // What it sees from its `impl` or trait can be used in all of it.
        if owner.is_some()
            && self.recorder.is_some()
            && let Some(around) = syntax.syntax().ancestors().skip(1).find(|node| {
                matches!(
                    node.kind(),
                    gcsl2_syntax::SyntaxKind::ImplDecl | gcsl2_syntax::SyntaxKind::TypeDecl
                )
            })
        {
            let inside = self.inside_braces(&around);
            self.note_scope(inside, false);
        }
        let static_fn = matches!(
            owner,
            Some(Owner::Impl {
                is_static: true,
                ..
            })
        );
        // A definition of a kind is ordered as its kind's body is, unless
        // it says otherwise, and cannot be ordered where that is not.
        let kind = self.kind_of(id, &syntax);
        let ordered = match (&kind, syntax.arrow()) {
            (Some(kind), Some(arrow)) if !kind.ty.ordered => {
                self.kind_forbids_order(kind, &syntax, &arrow);
                true
            }
            (_, Some(_)) => true,
            (_, None) if syntax.colon().is_some() => false,
            (Some(kind), None) => kind.ty.ordered,
            (None, None) => false,
        };
        if let (Some(_), Some(params)) = (syntax.as_kinded(), syntax.type_params()) {
            self.report(
                Diagnostic::error(
                    "a definition of a kind takes no type parameters of its own",
                    self.span(params.syntax()),
                )
                .with_note("its kind gives it what it gives: the kind's type parameters are found from its body"),
            );
        }
        // A definition of a kind is a function of its parameters that
        // calls its kind with its name and its body: see `crate::kinds`.
        // Its body is ordered as `ordered` says, and calling it is
        // ordered as calling its kind is.
        let (body, result, ordered) = match &kind {
            Some(kind) => {
                self.defs[id.0].body_ordered = ordered;
                (BodySyntax::Kinded(syntax.clone()), None, kind.ordered)
            }
            None => (body, syntax.result(), ordered),
        };

        let spec = FunctionSpec {
            params: syntax.params(),
            expected: None,
            result,
            ordered,
            body,
            def: Some(id),
            inferred: Vec::new(),
            probing: false,
            // A part of a dotted declaration is a plain function, and so is
            // an `extern fn`.
            method: (self.scopes.scopes[scope].object
                && owner.is_none()
                && syntax.prefix().is_none()
                && self.defs[id.0].provider.is_none())
            .then_some(scope),
            receiver: receiver.flatten(),
            static_fn,
            carried: Vec::new(),
            type_params: syntax.type_params(),
            throws: syntax.throws(),
            span: self.span(syntax.syntax()),
        };
        let (checked, reads, _) = self.function(spec);
        let checked_ty = match &checked {
            Ok((_, ty)) | Err(Some(ty)) => Some(ty.clone()),
            Err(None) => None,
        };
        if syntax.as_kind().is_some()
            && let Some(ty) = &checked_ty
        {
            self.check_kind_shape(id, &syntax, ty);
        }
        if owner.is_some() {
            self.scopes.scopes.pop();
        }

        self.on_demand.pop();
        self.flow.control = control;
        self.declaring = declaring;
        self.callables = callables;
        self.flow.loops = loops;
        self.flow.narrowings.extend(hidden_narrowings);
        for unit in &hidden_units {
            let scope = self.units[unit.index()]
                .scope
                .take()
                .expect("a unit's scope is kept while it is not on the stack");
            self.scopes.scopes.push(scope);
        }
        self.scopes.scopes.extend(hidden_blocks);
        self.unit_stack.extend(hidden_units);
        self.builder.reopen(suspended);
        if let Some(open) = fragment {
            self.builder.reopen_only(open);
        }
        self.switch_file(file);
        if let Some(entered) = entered {
            self.leave_chain(entered);
        }

        self.log_def(id);
        let def = &mut self.defs[id.0];
        def.reads = reads;
        def.state = match &checked {
            Ok((body, ty)) => DefState::Checked {
                body: DefBody::Built(*body),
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
        if self.answering && self.defs[id.0].is_top_level() {
            self.checked_top_level.push(id);
        }
        self.propagate_throws();
        match &self.defs[id.0].state {
            DefState::Checked { body, ty } => Some((*body, ty.clone())),
            _ => None,
        }
    }

    /// The body definition `id`'s body is built in: where it is declared,
    /// or, for one the program declares checked by a computation that
    /// answers for one definition, the root of that answer's own fragment.
    fn def_parent(&self, id: DefId) -> BodyId {
        if self.answering && id.0 < self.declared_defs {
            BodyId::ROOT
        } else {
            self.defs[id.0].parent
        }
    }

    /// How many bodies are open when definition `id`'s parent is the
    /// innermost: see [`def_parent`](Self::def_parent).
    fn def_depth(&self, id: DefId) -> usize {
        if self.answering && id.0 < self.declared_defs {
            1
        } else {
            self.defs[id.0].depth
        }
    }

    /// Records that the definition being checked, if any, calls `callee`,
    /// so that what `callee` throws, once it is known, it throws too. For a
    /// call in a `try`'s body, that is only what `callee` is found to throw
    /// beyond what it was known to throw here, which its `catch` handles.
    pub(crate) fn note_def_call(&mut self, callee: DefId) {
        let mut caught = false;
        let caller = self.callables.iter().rev().find_map(|callable| {
            caught |= callable.catches;
            callable.def_id
        });
        let Some(caller) = caller.filter(|caller| *caller != callee) else {
            return;
        };
        let key = (caller, callee, caught);
        if !self.def_call_set.contains_key(&key) {
            let known = self.known_throws(callee);
            self.def_call_set.insert(key, known);
            let call = DefCall {
                seq: self.next_call,
                caller,
                callee,
                caught,
            };
            self.next_call += 1;
            self.def_calls.push(call);
            for end in [caller, callee] {
                self.calls_of.entry(end).or_default().push(call);
                self.changed_defs.push(end);
            }
        }
    }

    /// What definition `id` is known to throw so far: all of it once it is
    /// checked, unless it calls itself through another, and what its
    /// signature says while it is being checked.
    fn known_throws(&self, id: DefId) -> Ty {
        let throws = match &self.defs[id.0].state {
            DefState::Checked { ty, .. } => ty.throws.as_ref(),
            DefState::Checking {
                signature: Some(signature),
                ..
            } => signature.throws.as_ref(),
            _ => return Ty::Never,
        };
        // A callable that does not say can throw anything.
        match throws {
            Some(throws) => throws.errors.clone(),
            None => self.error_ty().unwrap_or(Ty::Never),
        }
    }

    /// Adds to each definition that calls another what the other throws.
    /// A definition checked while one it calls was being checked, as in
    /// mutual recursion, saw only part of what that one throws: this is
    /// the rest of the fixed point. A definition whose errors are written
    /// keeps them.
    ///
    /// The calls are visited in the order they were found, again and again
    /// until a pass over them changes nothing, which decides the order of
    /// the members of the unions made. Once that is done no call can add
    /// anything, and a call can again only once its caller or callee
    /// changes. So each pass visits, in that order, only the calls of the
    /// definitions that have changed since: those changed before this
    /// one, and, for the calls after one that adds to its caller, its
    /// caller. Each definition is checked once, so this costs as much as
    /// the calls of the definitions that change, not every call each time.
    fn propagate_throws(&mut self) {
        let mut pass = std::collections::BTreeSet::new();
        for id in std::mem::take(&mut self.changed_defs) {
            if let Some(calls) = self.calls_of.get(&id) {
                pass.extend(calls.iter().copied());
            }
        }
        loop {
            let mut next = std::collections::BTreeSet::new();
            let mut changed = false;
            while let Some(call) = pass.pop_first() {
                if !self.propagate_call(call) {
                    continue;
                }
                changed = true;
                for made in &self.calls_of[&call.caller] {
                    if made.seq > call.seq {
                        pass.insert(*made);
                    } else {
                        next.insert(*made);
                    }
                }
            }
            if !changed {
                break;
            }
            pass = next;
        }
        self.changed_defs.clear();
    }

    /// Adds to `caller` what `callee` throws, if it is not there yet;
    /// whether it was not.
    fn propagate_call(&mut self, call: DefCall) -> bool {
        let DefCall { caller, callee, .. } = call;
        let (
            DefState::Checked { ty: callee_ty, .. },
            DefState::Checked {
                ty: caller_ty,
                body,
            },
        ) = (&self.defs[callee.0].state, &self.defs[caller.0].state)
        else {
            return false;
        };
        let (Some(extra), Some(own)) = (&callee_ty.throws, &caller_ty.throws) else {
            return false;
        };
        // What the callee was found to throw after the caller's body was
        // checked against what it was known to throw then.
        let key = (caller, callee, call.caught);
        let later = extra.errors.subtract(&self.def_call_set[&key]);
        if self.defs[caller.0].throws_written {
            // A written claim is kept, and must still hold. What breaks it
            // is the caller's, found after it was checked.
            if let Some((at, checked_in)) = self.defs[caller.0].throws_at {
                let later = Throws {
                    errors: later,
                    params: Vec::new(),
                };
                if let Some(diagnostic) = crate::failure::throws_claim_broken(&later, own, at) {
                    let found = extra.errors.clone();
                    self.report_in(diagnostic, checked_in);
                    // Each error once.
                    self.def_call_set.insert(key, found);
                }
            }
            return false;
        }
        // A `catch` handles what the callee was known to throw where it
        // was called, but not what it was found to throw after.
        let extra = if call.caught {
            later
        } else {
            extra.errors.clone()
        };
        if extra.fits(&own.errors) {
            return false;
        }
        let throws = Arc::new(Throws {
            errors: Ty::union([own.errors.clone(), extra]),
            params: own.params.clone(),
        });
        let ty = Arc::new(FnTy {
            throws: Some(throws),
            ..(**caller_ty).clone()
        });
        let body = *body;
        self.log_def(caller);
        self.defs[caller.0].state = DefState::Checked {
            body,
            ty: ty.clone(),
        };
        let binding = self.defs[caller.0].binding;
        self.scopes.bindings[binding.0].declared = Ty::Function(ty.clone());
        self.scopes.bindings[binding.0].current.ty = Ty::Function(ty);
        true
    }

    /// Declares `syntax`, a method of `owner`, in the current block: a
    /// definition that no name refers to, which is reached through the
    /// values it is called on, or, for a `static fn`, through its type.
    /// `None`, having reported it, if its name is computed.
    pub(crate) fn declare_method(&mut self, syntax: &FnDef, owner: Owner) -> Option<DefId> {
        if let Some(computed) = syntax.computed() {
            self.not_built(computed.syntax(), "computed method names");
            return None;
        }
        let name_node = syntax.name()?;
        let name: Arc<str> = name_node.text()?.into();
        let name_span = self.span(name_node.syntax());
        let id = DefId(self.defs.len());
        let binding = BindingId(self.scopes.bindings.len());
        let current = self.version(None, Ty::Error, name_span);
        self.scopes.bindings.push(BindingInfo {
            name: name.clone(),
            name_span,
            local: true,
            mut_range: None,
            written: None,
            declared: Ty::Error,
            current,
            read: true,
            assigned: false,
            def: Some(id),
            call_only: None,
            ty_binding: None,
            attached: None,
        });
        self.note_binding(binding, false);
        let provider = syntax
            .extern_token()
            .map(|_| self.extern_provider(syntax.extern_provider()));
        self.defs.push(Def {
            syntax: crate::Place::new(self.file, syntax.syntax()),
            throws_written: syntax.throws().is_some(),
            throws_at: None,
            provider,
            name,
            binding,
            scope: self.scopes.scopes.len() - 1,
            parent: self.builder.current_body(),
            depth: self.builder.depth(),
            narrowings: self.flow.narrowings.len(),
            state: DefState::Unchecked,
            reads: Vec::new(),
            attached: false,
            owner: Some(owner),
            file: self.file,
            unit: self.unit_at(self.scopes.scopes.len() - 1),
            at: None,
            form: DefForm::Function,
            kind: None,
            body_ordered: false,
            in_object: false,
        });
        self.found_def(syntax);
        Some(id)
    }

    /// Keeps `syntax`, of the definition just declared, if it is declared
    /// while the program is: see [`Checker::found_defs`].
    fn found_def(&mut self, syntax: &FnDef) {
        if !self.traits_ready && self.found_defs.len() + 1 == self.defs.len() {
            self.found_defs.push(syntax.clone());
        }
    }

    /// The syntax of definition `id`'s `fn`.
    pub(crate) fn def_syntax(&self, id: DefId) -> FnDef {
        match self.found_defs.get(id.0) {
            Some(syntax) => syntax.clone(),
            None => self.fn_def(&self.defs[id.0].syntax),
        }
    }

    /// The type of method `id`, checking it if it has not been; `None` if
    /// it is wrong, having reported it. It is used at `span`.
    pub(crate) fn method_type(&mut self, id: DefId, span: Span) -> Option<Arc<FnTy>> {
        self.ensure_checked(id, Some(span)).map(|(_, ty)| ty)
    }

    /// Reads a bundled method's written signature for completion without
    /// checking its body or evaluating any defaults: a method of one of the
    /// prelude's `impl`s, or a default method of one of its traits.
    pub(crate) fn prelude_signature(&mut self, id: DefId) -> Option<Arc<FnTy>> {
        let def = &self.defs[id.0];
        let owner = def.owner.clone()?;
        let bundled = match &owner {
            Owner::Impl { index, .. } => self.impls[*index].prelude,
            Owner::Trait(_) => {
                let prelude = self._declared.as_ref().map(|declared| declared.file);
                Some(def.file) == prelude || self.modules.is_prelude_file(def.file)
            }
        };
        if !bundled {
            return None;
        }
        let scope = def.scope;
        let file = def.file;
        let syntax = self.def_syntax(id);
        let file = self.switch_file(file);
        let scopes = self.scopes.scopes.split_off(scope + 1);
        let units = std::mem::take(&mut self.unit_stack);
        let recorder = self.recorder.take();
        let bindings = self.scopes.bindings.len();
        self.enter_owner(owner);
        let signature = self.written_signature(&syntax);
        self.scopes.scopes.pop();
        self.scopes.bindings.truncate(bindings);
        self.recorder = recorder;
        self.unit_stack = units;
        self.scopes.scopes.extend(scopes);
        self.switch_file(file);
        signature.map(Arc::new)
    }

    /// A reference, at `span`, to method `id`: a new function value, bound
    /// to the value in `this` unless it is a `static fn`. `None` if it is
    /// wrong, having reported it.
    pub(crate) fn method_ref(
        &mut self,
        id: DefId,
        this: Option<SlotAt>,
        span: Span,
    ) -> Option<(gcsl2_runtime::ir::NodeId, Arc<FnTy>)> {
        let (body, ty) = self.ensure_checked(id, Some(span))?;
        let node = self.def_function(id, body, this, span);
        Some((node, ty))
    }

    /// The name of definition `id`.
    pub(crate) fn def_name(&self, id: DefId) -> Arc<str> {
        self.defs[id.0].name.clone()
    }

    /// A new function value, at `span`, of definition `id`, whose body is
    /// `body`, bound to the value in `this` if it is given. A definition
    /// of another fragment, one declared at the top level of another unit
    /// or in the prelude, is read through a global.
    fn def_function(
        &mut self,
        id: DefId,
        body: DefBody,
        this: Option<SlotAt>,
        span: Span,
    ) -> gcsl2_runtime::ir::NodeId {
        let name = self.defs[id.0].name.clone();
        let foreign = match body {
            DefBody::Answered(global) => Some(self.add(NodeKind::Global(global), span)),
            DefBody::Built(body) if self.builder.root_of(body) != self.builder.current_root() => {
                Some(self.foreign_function(body, name.clone(), span))
            }
            DefBody::Built(_) => None,
        };
        if let Some(function) = foreign {
            return match this {
                Some(this) => {
                    let this = self.slot_ref(this);
                    self.add(NodeKind::Bind(function, this), span)
                }
                None => function,
            };
        }
        let DefBody::Built(body) = body else {
            unreachable!("a definition checked alone is read through a global")
        };
        let up = self
            .builder
            .depth()
            .checked_sub(self.def_depth(id))
            .expect("a definition is used inside its block");
        let this = this.map(|slot| self.slot_ref(slot));
        self.add(
            NodeKind::Closure {
                body,
                up: u32::try_from(up).expect("bodies nest fewer than 2 ** 32 deep"),
                name,
                this,
            },
            span,
        )
    }

    /// A node, at `span`, that reads a function of `body`, named `name`, a
    /// top-level definition's body in another fragment: through a global
    /// that holds a function of it made in that fragment's root, made the
    /// first time one is needed.
    fn foreign_function(
        &mut self,
        body: BodyId,
        name: Arc<str>,
        span: Span,
    ) -> gcsl2_runtime::ir::NodeId {
        let global = self.function_global(body, name, span);
        self.add(NodeKind::Global(global), span)
    }

    /// The global that holds a function of `body`, named `name`, a
    /// top-level definition's body, made in its fragment's root, at
    /// `span`, the first time one is needed.
    fn function_global(
        &mut self,
        body: BodyId,
        name: Arc<str>,
        span: Span,
    ) -> gcsl2_runtime::ir::GlobalId {
        if let Some(global) = self.builder.global_function(body) {
            return global;
        }
        let root = self.builder.root_of(body);
        let open = self.builder.open_only(vec![root]);
        let node = self.add(
            NodeKind::Closure {
                body,
                up: 0,
                name,
                this: None,
            },
            span,
        );
        let slot = self.builder.slot(node);
        self.builder.reopen_only(open);
        self.builder.function_global(root, slot, body)
    }

    /// The global that holds a function of top-level definition `id`, for
    /// a fragment built apart that took it from its answer: the global its
    /// own answer is read through, if the program took it too, or one made
    /// in its unit's fragment, if the program checked it.
    ///
    /// # Panics
    ///
    /// If it is not checked without fault, as it is in a program without
    /// errors that took an answer that reads it.
    pub(crate) fn def_global(&mut self, id: DefId) -> gcsl2_runtime::ir::GlobalId {
        match self.defs[id.0].state {
            DefState::Checked {
                body: DefBody::Answered(global),
                ..
            } => global,
            DefState::Checked {
                body: DefBody::Built(body),
                ..
            } => {
                let name = self.defs[id.0].name.clone();
                let span = self.scopes.bindings[self.defs[id.0].binding.0].name_span;
                self.function_global(body, name, span)
            }
            ref state => {
                panic!("a definition an answer reads is checked in its program, not {state:?}")
            }
        }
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
        // A function in an object called from another in the same object is
        // called on the same object.
        // An `extern fn` is called on no object.
        let def_scope = self.defs[id.0].scope;
        let this = self
            .this()
            .filter(|this| this.scope == def_scope && self.scopes.scopes[def_scope].object)
            .filter(|_| self.defs[id.0].provider.is_none())
            .map(|this| this.slot);
        let mut node = self.def_function(id, body, this, span);
        // Only a spread rebinds a function in an object (the language
        // design, section 4): named as a value anywhere but as one of its
        // own block's fields, it is kept to that block's fields, so that
        // put in another object, or in a list, it does not read the fields
        // of the object it is read through. Called at once, or bound to
        // the object its caller was called on, nothing binds it later.
        let (name, binding) = (self.defs[id.0].name.clone(), self.defs[id.0].binding);
        if this.is_none()
            && self.defs[id.0].in_object
            && !self.stays_bindable(span, Some(def_scope), &name, binding)
        {
            node = self.add(NodeKind::KeepOwn(node), span);
        }
        Typed::new(node, Ty::Function(ty))
    }

    /// Whether a function in an object, read at `span` through `binding`,
    /// named `name` and declared in the scope `scope` (`None` if it is
    /// another unit's), stays one that a read through an object binds: as
    /// what a call calls, or as the whole value of a field of the very
    /// block that declares it, as `g = boots` beside `fn boots`. Read
    /// anywhere else, it is kept to its own block's fields: only a spread
    /// rebinds a function (the language design, section 4).
    pub(crate) fn stays_bindable(
        &self,
        span: Span,
        scope: Option<usize>,
        name: &str,
        binding: BindingId,
    ) -> bool {
        match self.bindable_ok {
            Some((range, None)) => range == span.range,
            // Declared in the very block whose field it is: not one of
            // another unit, whose scope's place can be the same number.
            Some((range, Some(field_scope))) => {
                range == span.range
                    && scope == Some(field_scope)
                    && self
                        .scopes
                        .scopes
                        .get(field_scope)
                        .and_then(|block| block.names.get(name))
                        == Some(&binding)
            }
            None => false,
        }
    }

    /// Records, for each callable being checked that `name`, read at
    /// `span`, is from outside, that its body read that version of it.
    pub(crate) fn note_outer_read(&mut self, name: &str, id: BindingId, found: usize, span: Span) {
        // A binding of another unit, taken from its answer at its last
        // value, which nothing here can change: and numbered here, not as
        // the program numbers it.
        if !self.taken_bindings.is_empty() && self.taken_bindings.contains(&id) {
            return;
        }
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

    /// Whether the innermost callable that keeps code here from changing a
    /// binding found in scope `found` is a `try` or its `catch`.
    pub(crate) fn changed_across_try(&self, found: usize) -> bool {
        self.callables
            .iter()
            .rev()
            .take_while(|callable| found < callable.scope)
            .find(|callable| !callable.in_place)
            .is_some_and(|callable| callable.barrier)
    }

    /// Whether code here can change binding `id`, found in scope `found`:
    /// whether every callable being checked that it is from outside runs
    /// in place, and carries it.
    pub(crate) fn may_change(&self, id: BindingId, found: usize) -> bool {
        self.callables
            .iter()
            .rev()
            .take_while(|callable| found < callable.scope)
            .all(|callable| callable.in_place && callable.changes.contains(&id))
    }

    /// Reports a use of `name`, a call-only parameter, binding `id` found
    /// in scope `found`, at `range`, unless it is called or given to
    /// another call-only parameter, in code that runs in place. Returns
    /// whether it reported it.
    pub(crate) fn misused_call_only(
        &mut self,
        name: &str,
        id: BindingId,
        found: usize,
        range: TextRange,
    ) -> bool {
        let span = Span::new(self.file, range);
        let shown = quoted(name);
        let declared = self.scopes.bindings[id.0].name_span;
        if self.call_only_ok != Some(range) {
            let diagnostic = Diagnostic::error(format!("{shown} can only be called"), span)
                .with_label(declared, format!("{shown} is a call-only parameter"))
                .with_note(
                    "a callable parameter can only be called, or given to another call-only parameter: it cannot be stored, returned, or given to an `escaping` parameter",
                );
            // A lambda's parameter is call-only because the type it is given
            // as says so, which is where it can change.
            let of_lambda = self
                .source
                .covering_element(declared.range)
                .ancestors()
                .find(|node| {
                    matches!(
                        node.kind(),
                        gcsl2_syntax::SyntaxKind::LambdaExpr
                            | gcsl2_syntax::SyntaxKind::FnDef
                            | gcsl2_syntax::SyntaxKind::BlockExpr
                    )
                })
                .is_none_or(|node| node.kind() != gcsl2_syntax::SyntaxKind::FnDef);
            let diagnostic = if of_lambda {
                diagnostic.with_help(
                    "to let it be stored, mark this parameter `escaping` in the type the lambda is given as, as in `(escaping (Int): Int): Int`",
                )
            } else {
                diagnostic.with_possible_suggestion(
                    "to let it be stored, declare it `escaping`",
                    Span::new(self.file, TextRange::empty(declared.range.start())),
                    "escaping ",
                )
            };
            self.report(diagnostic);
            return true;
        }
        let stored = self
            .callables
            .iter()
            .rev()
            .take_while(|callable| found < callable.scope)
            .any(|callable| !callable.in_place);
        if stored {
            self.report(
                Diagnostic::error(
                    format!("{shown} can only be called by code that runs in place"),
                    span,
                )
                .with_label(declared, format!("{shown} is a call-only parameter"))
                .with_note(
                    "a function or lambda that can be stored could call it after the call it was given to has ended",
                ),
            );
            return true;
        }
        false
    }

    /// Adds a note to `diagnostic`, about a name that is not defined, if a
    /// definition checked before its declaration reads a binding of that
    /// name declared after its first use.
    pub(crate) fn explain_undeclared(&mut self, name: &str, diagnostic: Diagnostic) -> Diagnostic {
        let Some(&id) = self.on_demand.last() else {
            return diagnostic;
        };
        let syntax = self.def_syntax(id);
        let def = &self.defs[id.0];
        let Some(block) = syntax.syntax().parent() else {
            return diagnostic;
        };
        let def_start = syntax.syntax().text_range().start();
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
        self.excused.insert(Span::new(self.file, declared));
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
    pub(crate) fn function(
        &mut self,
        spec: FunctionSpec,
    ) -> (CheckedFunction, Vec<OuterRead>, Vec<Ty>) {
        let params: Vec<gcsl2_syntax::ast::Param> = spec
            .params
            .as_ref()
            .map(|list| list.params().collect())
            .unwrap_or_default();
        let lambda = spec.def.is_none();
        // A generic definition's type parameters are in a scope around its
        // parameters'.
        let type_vars = self.type_vars(spec.type_params.as_ref());
        // Its parameters can be used anywhere in it, and, while its body is
        // being written, after it.
        let inside = self.recorder.is_some().then(|| {
            let body = match &spec.body {
                BodySyntax::Block(block) => self.inside_braces(block.syntax()).range.end(),
                other => other.syntax().text_range().end(),
            };
            let range = spec.span.range;
            Span::new(
                spec.span.file,
                TextRange::new(range.start(), range.end().max(body)),
            )
        });
        if spec.type_params.is_some() {
            self.scopes.push();
            if let Some(inside) = inside {
                self.note_scope(inside, false);
            }
            self.declare_type_params(&type_vars, spec.type_params.as_ref());
        }
        // A kind's last parameter is the body it is given, which it can
        // always keep: it is `escaping`, whether or not it is written so.
        let kind_body = spec
            .def
            .filter(|def| self.defs[def.0].form == DefForm::Kind)
            .and_then(|_| params.len().checked_sub(1));
        // A definition's callable parameter is call-only unless it is
        // `escaping`, and a lambda's is where it is given as one. Each
        // takes, as an input after the parameters, the state its calls take
        // and leave.
        let call_only: Vec<bool> = params
            .iter()
            .enumerate()
            .map(|(index, param)| {
                if param.escaping().is_some() || param.rest().is_some() || kind_body == Some(index)
                {
                    return false;
                }
                if lambda {
                    return spec
                        .expected
                        .as_ref()
                        .and_then(|expected| expected.params.get(index))
                        .is_some_and(is_call_only);
                }
                param
                    .ty()
                    .and_then(|annotation| annotation.ty())
                    .and_then(|ty| self.type_expr(&ty, false))
                    .is_some_and(|ty| matches!(ty, Ty::Function(_)))
            })
            .collect();
        let states = call_only.iter().filter(|call_only| **call_only).count();
        let stateful = !spec.carried.is_empty();
        // A function in an object takes the object it is called on first,
        // and so does a method.
        let first = usize::from(spec.method.is_some() || spec.receiver.is_some());
        let body = self
            .builder
            .begin_body(first + params.len() + states + usize::from(stateful));
        if stateful {
            self.builder.set_stateful();
        }
        if first == 1 {
            self.builder.set_method();
        }
        let depth = self.builder.depth();
        let this = spec
            .method
            .map(|scope| self.this_input(scope, depth, spec.span))
            .or_else(|| {
                // A method's `this` is always given: it is called on a value.
                let ty = spec.receiver.clone()?;
                let slot = SlotAt::at(&self.builder, depth, self.builder.input(0));
                Some((This::method(slot, ty), Vec::new()))
            });
        self.scopes.push();
        if let Some(mut inside) = inside {
            // Inside its type parameters' scope, from its parameters.
            if spec.type_params.is_some()
                && let Some(list) = &spec.params
            {
                let start = list.syntax().text_range().start().max(inside.range.start());
                inside.range = TextRange::new(start, inside.range.end().max(start));
            }
            self.note_scope(inside, false);
        }
        if let Some(def) = spec.def {
            self.note_this_in_scope(def, this.as_ref().map(|(this, _)| &this.ty));
        }
        let scope = self.scopes.scopes.len() - 1;
        self.callables.push(Callable {
            scope,
            reads: this
                .as_ref()
                .map_or_else(Vec::new, |(_, reads)| reads.clone()),
            changes: spec.carried.iter().map(|(id, _)| *id).collect(),
            in_place: stateful,
            def: spec.def.is_some(),
            this: this.map(|(this, _)| this),
            static_fn: spec.static_fn,
            barrier: false,
            catches: false,
            params: Vec::new(),
            def_id: spec.def,
        });
        let outer_loops = std::mem::replace(
            &mut self.flow.loops,
            vec![LoopContext::callable(Vec::new())],
        );
        if lambda
            && let Some((span, param)) = &self.wrapped_thunk
            && *span == spec.span
        {
            self.flow.loops[0].thunk = Some(param.clone());
        }
        // What it is written to throw, which is checked against what its
        // body throws, and is what a call of it while it is checked throws.
        let written_throws = self.throws_clause(spec.throws.clone(), true);
        let written_throws_span = spec
            .throws
            .as_ref()
            .and_then(gcsl2_syntax::ast::ThrowsClause::ty)
            .map(|ty| self.span(ty.syntax()));
        let trying = std::mem::replace(&mut self.trying, false);
        self.begin_errors();

        let builtin = spec.def.is_some_and(|id| {
            self.defs[id.0].provider == Some(crate::operation::Provider::Builtin)
        });

        let branch = self.branch(&[], |this| {
            let mut ok = true;
            let mut param_tys: Vec<ParamTy> = Vec::with_capacity(params.len());
            let mut rest_seen: Option<Span> = None;
            // The bindings it changes start with the values it is given.
            let mut carried: Vec<(BindingId, SlotAt)> = Vec::new();
            if stateful {
                let state = SlotAt::at(
                    &this.builder,
                    depth,
                    this.builder.input(first + params.len() + states),
                );
                for (index, (id, ty)) in spec.carried.iter().enumerate() {
                    let state_node = this.load(state, spec.span);
                    let index = u32::try_from(index).expect("fewer than 2 ** 32 bindings");
                    let node = this.add(NodeKind::Field(state_node, index), spec.span);
                    let slot = this.slot(node);
                    let mut version = this.version(Some(slot), ty.clone(), spec.span);
                    version.read = true;
                    this.set_version(*id, version);
                    carried.push((*id, slot));
                }
            }
            let mut state_index = first + params.len();
            for (index, param) in params.iter().enumerate() {
                let span = this.span(param.syntax());
                let input = SlotAt::at(&this.builder, depth, this.builder.input(first + index));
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
                    // It runs only if no argument is given.
                    let typed = this.lazily(false, default_span, |this| this.expr(default));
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
                            this.builder.set_default(first + index, slot.slot);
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
                // A primitive reads the checked inputs directly. A
                // coercion of its local binding would never be used.
                let coercion = (!builtin).then(|| this.full_coercion(&value_ty)).flatten();
                let value = match coercion {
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
                    if let Some(recorder) = &mut this.recorder {
                        recorder.declaring =
                            Some((crate::facts::Role::Parameter, param.ty().is_none()));
                    }
                    this.declare_pattern(&pattern, Some(slot), value_ty);
                    if let Some(recorder) = &mut this.recorder {
                        recorder.declaring = None;
                    }
                    this.callables
                        .last_mut()
                        .expect("this callable")
                        .params
                        .push((binding, index));
                    // A primitive given a callable calls it, so a call of
                    // the primitive throws what its argument throws.
                    if builtin && matches!(ty, Ty::Function(_)) {
                        this.throws_param(binding);
                    }
                    if let (true, Some(probe), Pattern::Name(_)) = (probed, &mut this.probe, &pattern) {
                        probe.params.push((index, binding, None));
                    }
                    // A call-only parameter's state is a hidden binding,
                    // which each call of it changes.
                    if call_only[index] && let Pattern::Name(_) = &pattern {
                        let input =
                            SlotAt::at(&this.builder, depth, this.builder.input(state_index));
                        state_index += 1;
                        let state = this.hidden_state(binding, input, span);
                        this.callables
                            .last_mut()
                            .expect("this callable")
                            .params
                            .push((state, index));
                        carried.push((state, input));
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
                // A callable parameter that takes no state is not call-only,
                // whatever is written: its type must say how it is called.
                // So is a lambda's, unless it is given where one is, and
                // one whose type only its default gives.
                let escaping = escaping
                    || (matches!(ty, Ty::Function(_)) && !call_only[index])
                    || kind_body == Some(index);
                param_tys.push(ParamTy {
                    name,
                    ty,
                    default: default.is_some(),
                    rest,
                    escaping,
                });
            }
            this.flow.loops
                .last_mut()
                .expect("the callable's own context")
                .carried = carried;
            if this.recorder.is_some()
                && let Some(def) = spec.def
            {
                let defaults = params
                    .iter()
                    .map(|param| {
                        param
                            .default()
                            .map(|default| default.syntax().text().to_string().into())
                    })
                    .collect();
                let binding = this.defs[def.0].binding();
                this.note_defaults(binding, defaults);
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
            this.flow.loops
                .last_mut()
                .expect("the callable's own context")
                .result = result.clone();
            if let (Some(def), Some(result)) = (spec.def, &result) {
                this.log_def(def);
                this.defs[def.0].state = DefState::Checking {
                    body,
                    signature: Some(Arc::new(FnTy {
                        type_params: type_vars.clone(),
                        params: param_tys.clone(),
                        result: result.clone(),
                        ordered: spec.ordered,
                        // A call of it inside its own body throws nothing
                        // more than its body: the least fixed point.
                        throws: written_throws
                            .clone()
                            .flatten()
                            .or_else(|| Some(Throws::nothing())),
                        thunk: false,
                    })),
                };
            } else if let Some(def) = spec.def {
                this.log_def(def);
                this.defs[def.0].state = DefState::Checking {
                    body,
                    signature: None,
                };
            }

            // An `extern fn` has no code: its entry is its operation, made
            // once its type is known.
            if matches!(spec.body, BodySyntax::Operation(_)) {
                // The host is given every parameter.
                let params = &this.callables.last().expect("this callable").params;
                for (binding, _) in params.clone() {
                    this.scopes.bindings[binding.0].read = true;
                }
                return (ok, param_tys, result.map(|result| (result, result_span)));
            }
            let body_span = this.span(spec.body.syntax());
            // Its steps are items of its plan, between its exits.
            this.begin_steps(true);
            this.flow.control = true;
            let mut value = match &spec.body {
                BodySyntax::Block(block) => this.expr(&Expr::Block(block.clone())),
                BodySyntax::Expr(expr) => this.expr(expr),
                BodySyntax::Assignment(assignment) => {
                    this.flow.control = false;
                    this.assignment(assignment);
                    this.empty_object(body_span)
                }
                BodySyntax::Operation(_) => unreachable!("an `extern fn` has no code"),
                BodySyntax::Kinded(def) => {
                    let id = spec.def.expect("a definition of a kind is a definition");
                    this.kinded_call(id, def, body_span)
                }
            };
            this.flow.control = false;
            // A lambda given where a callable that gives `{}` is expected has
            // nothing to give: its last value is not used.
            let gives_nothing = lambda
                && spec
                    .expected
                    .as_ref()
                    .is_some_and(|expected| expected.result == Ty::empty_object());
            if gives_nothing && !this.flow.diverging && !value.ty.fits(&Ty::empty_object()) {
                value = this.empty_object(body_span);
            }
            if let Some(result) = &result {
                value = this.settle(value, result, body_span);
            }
            if !this.flow.diverging {
                let slot = value.node.map(|node| this.slot(node));
                this.exit(ExitKind::Stop, Some(slot), value.ty.clone(), body_span);
            }
            let unplanned = this.end_steps();
            debug_assert!(unplanned.is_empty(), "a callable's steps are planned");
            (ok, param_tys, result.map(|result| (result, result_span)))
        });
        let (mut ok, params_ty, written) = branch.value;
        // An `extern fn`'s result has nothing to be inferred from.
        let operation = match &spec.body {
            BodySyntax::Operation(syntax) => Some(syntax),
            _ => None,
        };
        if let Some(syntax) = operation
            && spec.result.is_none()
        {
            let at = syntax
                .name()
                .map_or(spec.span, |name| self.span(name.syntax()));
            self.report(
                Diagnostic::error("an `extern fn` needs its result's type written", at)
                    .with_note("it has no body to infer its result from")
                    .with_help("write the type after its parameters, as in `extern fn now(): Int`, or `-> {}` for an ordered one that gives nothing"),
            );
            ok = false;
        }

        let context = self.flow.loops.pop().expect("the callable's own context");
        self.flow.loops = outer_loops;
        let errors = self.end_errors();
        self.trying = trying;
        let callable = self.callables.pop().expect("this callable");
        let throws = self.throws_of(&errors, &callable.params);
        // Two members of one name that it can throw meet here.
        self.report_implicit_conflicts(&throws.errors, spec.span);
        if let (Some(Some(written)), Some(written_span)) = (&written_throws, written_throws_span) {
            ok &= self.check_throws_claim(&throws, written, written_span);
            // What a `catch` in it did not handle may be found after.
            if let Some(id) = spec.def {
                self.defs[id.0].throws_at = Some((written_span, self.checking_definition()));
            }
        }
        // A written claim says what its body throws; what its callable
        // parameters throw is still its callers' to add.
        let throws = match written_throws {
            Some(Some(written)) => Arc::new(Throws {
                errors: written.errors.clone(),
                params: throws.params.clone(),
            }),
            _ => throws,
        };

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
                    } else if exit.ty != Ty::Never {
                        self.note_fitted(&exit.ty, written, exit.span);
                    }
                }
                written.clone()
            }
            // Reported above.
            None if operation.is_some() => Ty::Error,
            None => {
                let result = Ty::union(exits.iter().map(|exit| exit.ty.clone()));
                self.report_implicit_conflicts(&result, spec.span);
                // A tool can show it after the parameters.
                if self.recorder.is_some()
                    && let Some(params) = &spec.params
                {
                    let end = params.syntax().text_range().end();
                    let at = Span::new(self.file, gcsl2_diagnostics::TextRange::empty(end));
                    self.note_result(at, &result);
                }
                result
            }
        };
        let ordered = self.body_ordered(&spec, errors.ordered);
        let ty = Arc::new(FnTy {
            type_params: type_vars,
            params: params_ty,
            result: result.clone(),
            ordered,
            throws: Some(throws),
            thunk: false,
        });

        let mut plan = context.plan;
        let plan = plan.pop().expect("the body's own sequence");
        let end = self.add(NodeKind::Unreachable, spec.span);
        // Each exit gives its value, as its declared type, and, if the body
        // carries state, the state it leaves. A body with call-only
        // parameters gives an object of its value and each one's state. A
        // lambda that changes its caller's bindings gives an object of that,
        // and of their values, as one object: see `NodeKind::CallInPlace`.
        let coercion = written.as_ref().and_then(|(written, _)| {
            // A Float result needs a numeric conversion only if a return
            // can give an Int. A redundant conversion can report an error
            // in the caller that first needs this definition.
            if written.unfold() == &Ty::Float && exits.iter().all(|exit| exit.ty.fits(written)) {
                None
            } else {
                self.full_coercion(written)
            }
        });
        // A distinct value given as a result of its payload's type loses its
        // mark.
        let unmark = written.as_ref().is_some_and(|(written, _)| {
            exits
                .iter()
                .any(|exit| crate::convert::loses_mark(&exit.ty, written))
        });
        let coercion = if unmark {
            Some(gcsl2_runtime::ir::Coercion::Plain(coercion.map(Arc::new)))
        } else {
            coercion
        }
        .map(Arc::new);
        let wrapped = stateful || states > 0;
        let span = spec.span;
        let entry = self.plan_node(&plan, end, span, &mut |this, index| {
            let exit = &exits[index];
            let mut value = exit.value??;
            if let Some(coercion) = &coercion {
                let load = this.load(value, span);
                let node = this.add(NodeKind::Coerce(load, coercion.clone()), span);
                value = this.slot(node);
            }
            if !wrapped {
                return Some(this.load(value, span));
            }
            let carried: Option<Vec<SlotAt>> =
                exit.carried.iter().map(|version| version.slot).collect();
            let carried = carried?;
            let (own, states) = carried.split_at(spec.carried.len());
            if !states.is_empty() {
                let mut fields = vec![value];
                fields.extend_from_slice(states);
                let node = pair_object(this, &fields, span);
                value = this.slot(node);
            }
            if !stateful {
                return Some(this.load(value, span));
            }
            let own = pair_object(this, own, span);
            let own = this.slot(own);
            Some(pair_object(this, &[value, own], span))
        });
        // An `extern fn`'s entry is its operation, given its parameters,
        // and the states of its call-only ones as they were given.
        let entry =
            match (operation, spec.def) {
                (Some(_), Some(def)) if ok => {
                    let inputs = first + params.len();
                    use crate::operation::Provider;
                    let receiver = spec.receiver.as_ref();
                    let call = match self.defs[def.0].provider {
                        Some(Provider::Builtin) => self.builtin_node(def, &ty, receiver, span),
                        Some(Provider::Host) => {
                            Some(self.operation_node(def, &ty, inputs, receiver, span))
                        }
                        Some(Provider::Invalid) | None => None,
                    };
                    call.map(|call| {
                        if states == 0 {
                            return call;
                        }
                        let mut fields = vec![self.slot(call)];
                        fields.extend((inputs..inputs + states).map(|input| {
                            SlotAt::at(&self.builder, depth, self.builder.input(input))
                        }));
                        pair_object(self, &fields, span)
                    })
                }
                (Some(_), _) => None,
                (None, _) => entry,
            };
        let entry = entry.filter(|_| ok);
        if let Some(entry) = entry {
            self.builder.set_entry(body, entry);
            self.builder.set_shape(body, Arc::new(ty.shape()));
            if !self.standard_host_only() {
                let params = ty
                    .params
                    .iter()
                    .map(|param| {
                        self.rt_type(&param.ty, &HashMap::new())
                            .unwrap_or(gcsl2_runtime::types::RtType::Any)
                    })
                    .collect();
                self.builder.set_host_params(body, params);
                // A host's argument is converted as a call written here
                // converts it: whatever its own type, to the parameter's.
                let coercions = ty
                    .params
                    .iter()
                    .map(|param| self.full_coercion(&param.ty).map(Arc::new))
                    .collect();
                self.builder.set_host_coercions(body, coercions);
            }
            if let Some(def) = spec.def {
                self.builder.set_definition(
                    body,
                    self.scopes.bindings[self.defs[def.0].binding().0].name_span,
                );
            }
        }
        self.pop_scope();
        if spec.type_params.is_some() {
            self.scopes.scopes.pop();
        }
        self.builder.end_body();
        let checked = match entry {
            Some(_) => Ok((body, ty)),
            None => Err(Some(ty)),
        };
        // The types a lambda's changed bindings can leave it with.
        let left: Vec<Ty> = (0..spec.carried.len())
            .map(|index| {
                Ty::union(
                    exits
                        .iter()
                        .map(|exit| exit.carried[index].ty.clone())
                        .filter(|ty| *ty != Ty::Error),
                )
            })
            .collect();
        (checked, callable.reads, left)
    }

    /// The first input of a function in the object block whose scope is
    /// `scope`, whose body is the current one, `depth` bodies deep: the
    /// object it is called on. A function called without one, as it is
    /// from its own block, is given an object of the fields declared above
    /// it, with their values there. Returns it, with the reads of those
    /// fields, which must still be what they are where it is declared.
    fn this_input(&mut self, scope: usize, depth: usize, span: Span) -> (This, Vec<OuterRead>) {
        let fields = self.this_fields(scope);
        let mut sources = Vec::with_capacity(fields.len());
        let mut reads = Vec::new();
        for (name, _, place) in &fields {
            let slot = match place {
                crate::block::ThisField::Slot(slot, id) => {
                    reads.push(OuterRead {
                        name: name.clone(),
                        binding: *id,
                        seq: self.scopes.bindings[id.0].current.seq,
                        span,
                    });
                    *slot
                }
                crate::block::ThisField::Spread { object, hint } => {
                    let object = self.load(*object, span);
                    let node = self.add(
                        NodeKind::FieldNamed {
                            object,
                            name: name.clone().into(),
                            hint: *hint,
                            bind: false,
                        },
                        span,
                    );
                    self.slot(node)
                }
            };
            sources.push(gcsl2_runtime::ir::FieldSource::Slot(self.slot_ref(slot)));
        }
        let listed: Vec<(Arc<str>, Ty)> = fields
            .iter()
            .map(|(name, ty, _)| (name.clone(), ty.clone()))
            .collect();
        let origins = self.block_origins(scope, &listed);
        let ty = ObjectTy::new(listed).with_origins(origins);
        let node = self.add(
            NodeKind::Object(gcsl2_runtime::ir::ObjectNode {
                keys: Box::default(),
                dynamic: Vec::new(),
                shape: Arc::new(ty.shape()),
                spreads: Vec::new(),
                fields: sources,
                definitions: None,
            }),
            span,
        );
        let default = self.slot(node);
        self.builder.set_default(0, default.slot);
        let this = This {
            scope,
            slot: SlotAt::at(&self.builder, depth, self.builder.input(0)),
            ty: Ty::Object(Arc::new(ty)),
        };
        (this, reads)
    }

    /// The object the nearest enclosing definition was called on, if it
    /// is a function in an object: lambdas do not change it.
    pub(crate) fn this(&self) -> Option<&This> {
        let def = self.callables.iter().rev().find(|callable| callable.def)?;
        def.this.as_ref()
    }

    /// `this`.
    pub(crate) fn this_expr(&mut self, span: Span) -> Typed {
        let Some(this) = self.this().cloned() else {
            let in_static = self
                .callables
                .iter()
                .rev()
                .find(|callable| callable.def)
                .is_some_and(|callable| callable.static_fn);
            let diagnostic = if in_static {
                Diagnostic::error("a `static fn` cannot use `this`", span).with_note(
                    "a `static fn` belongs to its type and is not called on a value, as in `Version.parse(\"1.3\")`",
                )
            } else {
                Diagnostic::error(
                    "`this` can only be used in a definition in an object or in an `impl`",
                    span,
                )
            };
            self.report(diagnostic);
            return Typed::ERROR;
        };
        // A top-level definition's `this` is its directory's object, of the
        // fields made before the definition, which only checking the
        // directory's statements gives: a computation that answers for the
        // definition alone, or for another unit's statements, has none of
        // them. So such a definition is checked where its statement is.
        if self.answering
            && let Some(unit) = self.unit_at(this.scope)
            && self.answering_unit != Some(unit)
        {
            self.unanswerable = true;
        }
        if self.recorder.is_some()
            && let Some(def) = self
                .callables
                .iter()
                .rev()
                .find(|callable| callable.def)
                .and_then(|callable| callable.def_id)
        {
            self.note_this(span, def, &this.ty);
        }
        Typed::new(self.load(this.slot, span), this.ty)
    }

    /// A read, at `span`, of field `name` of the object a function in an
    /// object is called on, if `id`, found in scope `found`, is such a
    /// field: it is read from that object, so that a copy of the object
    /// made with a spread gives its own value.
    pub(crate) fn field_through_this(
        &mut self,
        name: &str,
        id: BindingId,
        found: usize,
        span: Span,
    ) -> Option<Typed> {
        let this = self.this()?.clone();
        let binding = &self.scopes.bindings[id.0];
        if found != this.scope || binding.local || binding.def.is_some() {
            return None;
        }
        let ty = this.ty.field(name)?;
        let object = self.load(this.slot, span);
        let node = self.add(
            NodeKind::FieldNamed {
                object,
                name: name.into(),
                hint: crate::block::field_hint(&this.ty, name),
                bind: crate::block::has_function(&ty),
            },
            span,
        );
        Some(Typed::new(node, ty))
    }

    /// Declares the hidden binding that holds the state of call-only
    /// parameter `param`, whose value at the body's start is in `input`.
    /// Returns it.
    fn hidden_state(&mut self, param: BindingId, input: SlotAt, span: Span) -> BindingId {
        let id = BindingId(self.scopes.bindings.len());
        let name: Arc<str> = format!("{}#state", self.scopes.bindings[param.0].name).into();
        let mut current = self.version(Some(input), Ty::Any, span);
        current.read = true;
        self.scopes.bindings.push(BindingInfo {
            name,
            name_span: span,
            local: true,
            mut_range: Some(TextRange::empty(span.range.start())),
            written: None,
            declared: Ty::Any,
            current,
            read: true,
            assigned: true,
            def: None,
            call_only: None,
            ty_binding: None,
            attached: None,
        });
        self.scopes.bindings[param.0].call_only = Some(id);
        id
    }

    /// A lambda, given where a callable of type `expected` is, if it is.
    pub(crate) fn lambda(&mut self, lambda: &LambdaExpr, expected: Option<&Ty>) -> Typed {
        let Some(body) = lambda_body(lambda) else {
            return Typed::ERROR;
        };
        let span = self.span(lambda.syntax());
        self.lambda_from(lambda.params(), body, expected, span, false)
            .0
    }

    /// A lambda with `params` and `body`, at `span`, given where a callable
    /// of type `expected` is, if it is. If it runs `in_place`, because it
    /// is given to a call-only parameter, it can change bindings from
    /// outside it: returns them, with the types they have after it.
    ///
    /// A changed binding's type at the lambda's start is the union of its
    /// type before and those the lambda leaves it with, widened, as a
    /// loop's carried binding's is: the lambda can be called any number of
    /// times, each call starting with what the one before left.
    pub(crate) fn lambda_from(
        &mut self,
        params: Option<ParamList>,
        body: BodySyntax,
        expected: Option<&Ty>,
        span: Span,
        in_place: bool,
    ) -> (Typed, Vec<(BindingId, Ty)>) {
        const COST: usize = 22;
        if !self.nest(COST, body.syntax()) {
            return (Typed::ERROR, Vec::new());
        }
        let checked = self.lambda_nested(params, body, expected, span, in_place);
        self.depth -= COST;
        checked
    }

    fn lambda_nested(
        &mut self,
        params: Option<ParamList>,
        body: BodySyntax,
        expected: Option<&Ty>,
        span: Span,
        in_place: bool,
    ) -> (Typed, Vec<(BindingId, Ty)>) {
        let expected = match expected {
            Some(Ty::Function(function)) => Some(function.clone()),
            _ => None,
        };
        let changed = if in_place {
            let mut nodes = vec![body.syntax()];
            if let Some(params) = &params {
                nodes.push(params.syntax());
            }
            self.assigned_in(&nodes)
        } else {
            Vec::new()
        };
        let written: Vec<Option<Ty>> = changed
            .iter()
            .map(|id| {
                self.scopes.bindings[id.0]
                    .written
                    .as_ref()
                    .map(|(ty, _)| ty.clone())
            })
            .collect();
        let mut carried: Vec<(BindingId, Ty)> = changed
            .iter()
            .zip(&written)
            .map(|(id, written)| {
                let ty = written
                    .clone()
                    .unwrap_or_else(|| self.scopes.bindings[id.0].current.ty.widen());
                (*id, ty)
            })
            .collect();
        let mut rounds = 0;
        loop {
            let checkpoint = self.checkpoint();
            let (typed, left) = self.lambda_round(
                params.clone(),
                body.clone(),
                expected.clone(),
                span,
                carried.clone(),
            );
            let next: Vec<Ty> = carried
                .iter()
                .zip(&left)
                .zip(&written)
                .map(|(((_, entry), left), written)| match written {
                    Some(written) => written.clone(),
                    None => Ty::union([entry.clone(), left.clone()]).widen(),
                })
                .collect();
            let growing = carried
                .iter()
                .zip(&next)
                .any(|((_, entry), next)| !next.fits(entry));
            rounds += 1;
            if !growing || rounds == 16 {
                self.keep(checkpoint);
                return (typed, carried);
            }
            self.restore(checkpoint);
            for ((_, entry), next) in carried.iter_mut().zip(next) {
                *entry = next;
            }
        }
    }

    /// Checks a lambda once, changing the `carried` bindings, which have
    /// those types at its start. Returns it, with the types they can have
    /// at its end.
    fn lambda_round(
        &mut self,
        params: Option<ParamList>,
        body: BodySyntax,
        expected: Option<Arc<FnTy>>,
        span: Span,
        carried: Vec<(BindingId, Ty)>,
    ) -> (Typed, Vec<Ty>) {
        let declaring = self.declaring.take();
        let control = std::mem::take(&mut self.flow.control);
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
                ordered: false,
                body: body.clone(),
                def: None,
                inferred: Vec::new(),
                probing: true,
                method: None,
                receiver: None,
                static_fn: false,
                carried: carried.clone(),
                type_params: None,
                throws: None,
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
        // A parameter that its first use does not decide either is decided
        // at each call: see `crate::generic`.
        if let Some(undecided) = self.undecided_params(
            params.as_ref(),
            expected.as_ref(),
            &inferred,
            !carried.is_empty(),
        ) {
            let typed = self.generic_lambda(params, body, span, inferred, undecided);
            self.flow.control = control;
            self.declaring = declaring;
            return (typed, Vec::new());
        }
        let spec = FunctionSpec {
            params,
            expected,
            result: None,
            ordered: false,
            body,
            def: None,
            inferred,
            probing: false,
            method: None,
            receiver: None,
            static_fn: false,
            carried,
            type_params: None,
            throws: None,
            span,
        };
        let (checked, _, left) = self.function(spec);
        self.flow.control = control;
        self.declaring = declaring;
        let typed = match checked {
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
        };
        (typed, left)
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
        if self.flow.loops.is_empty() && self.trying {
            self.report(
                Diagnostic::error("`return` cannot leave a `try` or a `catch`", span)
                    .with_note("a `try` gives a value of its own: return it after the `try`"),
            );
            return Typed::ERROR;
        }
        if !self.flow.loops.iter().any(|context| context.callable) {
            self.report(Diagnostic::error(
                "`return` can only be used in a function or a lambda",
                span,
            ));
            return Typed::ERROR;
        }
        // An argument given to a `Thunk` parameter does not look like a
        // function, so a `return` that would leave it is refused.
        if let Some(param) = self
            .flow
            .loops
            .iter()
            .rev()
            .find(|context| context.callable)
            .and_then(|context| context.thunk.clone())
        {
            let given = match &param {
                Some(name) => format!("the parameter {}", quoted(name)),
                None => "a `Thunk` parameter".to_owned(),
            };
            let wrapped = self.wrapped_thunk.as_ref().map(|(at, _)| *at);
            let mut diagnostic = Diagnostic::error(
                format!(
                    "this `return` would leave the thunk given to {given}, not the function it is written in"
                ),
                span,
            )
            .with_note("an argument given to a `Thunk` parameter is wrapped, and runs each time the thunk is called")
            .with_help("give the value as the argument instead, or compute it before the call");
            if let Some(at) = wrapped {
                diagnostic = diagnostic.with_label(at, "this argument is the thunk");
            }
            self.report(diagnostic);
            return Typed::ERROR;
        }
        // In a loop, it ends the iteration, and the loop, which returns.
        let kind = if self
            .flow
            .loops
            .last()
            .is_some_and(|context| context.callable)
        {
            ExitKind::Stop
        } else {
            ExitKind::Return
        };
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
        let result = self
            .flow
            .loops
            .iter()
            .rev()
            .find(|context| context.callable)
            .and_then(|context| context.result.clone());
        let typed = match result {
            Some(result) => self.settle(typed, &result, value_span),
            None => typed,
        };
        let slot = typed.node.map(|node| self.slot(node));
        self.exit(kind, Some(slot), typed.ty, value_span);
        self.flow.diverging = true;
        Typed::new(self.add(NodeKind::Unreachable, span), Ty::Never)
    }

    /// `f(a, name = b, ...rest)`, with a trailing block if there is one.
    pub(crate) fn call(&mut self, call: &CallExpr) -> Typed {
        // Arguments checked to work out a generic call's types are used by
        // the call, unless it is wrong.
        let mark = self.prechecked.len();
        let typed = self.call_checked(call);
        self.prechecked.truncate(mark);
        typed
    }

    fn call_checked(&mut self, call: &CallExpr) -> Typed {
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
        // A call-only parameter can be called: in place, taking and leaving
        // its state.
        let in_place = match &callee_expr {
            Expr::Name(name) => name.text().and_then(|text| {
                let (id, _) = self.scopes.lookup(&text)?;
                let state = self.scopes.bindings[id.0].call_only?;
                self.call_only_ok = Some(name.syntax().text_range());
                Some(state)
            }),
            _ => None,
        };
        // A generic definition can be called, as can one read from an
        // imported directory, as in `helpers.join(…)`.
        match &callee_expr {
            Expr::Name(name) => {
                self.generic_ok = Some(name.syntax().text_range());
                // Called at once, on no object: its own block's fields, as
                // a function kept to them would read.
                self.bindable_ok = Some((name.syntax().text_range(), None));
            }
            Expr::Field(field) => {
                if let Some(name) = field.field() {
                    self.generic_ok = Some(name.syntax().text_range());
                }
            }
            _ => {}
        }
        // `a?.f(…)` calls `f` unless `a` is `none`.
        if let Expr::Field(field) = &callee_expr
            && let Some(typed) = self.optional_call(call, field, &args, trailing.as_ref(), span)
        {
            return typed;
        }
        // So can a method whose call checks what it is given.
        let method_callee = matches!(callee_expr, Expr::Field(_)).then_some(callee_span);
        let outer_method_callee = std::mem::replace(&mut self.method_callee, method_callee);
        self.operation_used = None;
        let callee = self.expr(&callee_expr);
        self.method_callee = outer_method_callee;
        // A method of every object works out its type from the value.
        let callee = match method_callee.and_then(|at| self.take_object_call(at)) {
            Some(call) => self.object_call_type(&call, callee, &args, span),
            None => callee,
        };
        // Whether it is an `extern fn`, used where its name is written: a
        // method's use covers the value it is read from too.
        let callee_name = match &callee_expr {
            Expr::Name(name) => Some(name.syntax().text_range()),
            Expr::Field(field) => field.field().map(|name| name.syntax().text_range()),
            _ => None,
        };
        self.callee_operation = self
            .operation_used
            .take()
            .filter(|(at, _)| {
                callee_name.is_some_and(|name| {
                    at.range.contains_range(name) && at.range.end() == name.end()
                })
            })
            .map(|(_, provider)| provider);
        // Its name, as a refusal of what it is given names it.
        self.callee_shown = self.callee_operation.and(match &callee_expr {
            Expr::Name(name) => name.text(),
            Expr::Field(field) => field.field().and_then(|name| name.text()),
            _ => None,
        });
        if self.recorder.is_some() {
            self.note_callee(&callee_expr);
        }
        self.callee_binding = match &callee_expr {
            Expr::Name(name) => name
                .text()
                .and_then(|text| self.scopes.lookup(&text))
                .map(|(id, _)| id),
            Expr::KindedName(name) => name
                .key()
                .and_then(|key| self.scopes.lookup(&key))
                .map(|(id, _)| id),
            // A definition read through an import of its unit, as in
            // `helpers.join(…)`, is called as one read by its name is.
            Expr::Field(field) => {
                let unit = match field.object() {
                    Some(Expr::Name(object)) => object
                        .text()
                        .and_then(|text| self.scopes.lookup(&text))
                        .and_then(|(id, _)| match self.imported.get(&id) {
                            Some(crate::module::Imported::Unit(unit)) => Some(*unit),
                            _ => None,
                        }),
                    _ => None,
                };
                unit.zip(field.field().and_then(|name| name.text()))
                    .and_then(|(unit, name)| self.unit_binding(unit, &name, false))
            }
            _ => None,
        };
        let dispatch = method_callee.and_then(|span| self.take_dispatch(span));
        let overload = method_callee.and_then(|span| self.take_overload(span));
        let through = method_callee.and_then(|span| self.take_through(span));
        self.call_only_ok = None;
        self.generic_ok = None;
        self.bindable_ok = None;
        self.note_calling(call);
        // A method read through its type takes the value first.
        if let Some(through) = through {
            return self.call_through(&through, callee_span, &args, trailing.as_ref(), span);
        }
        if let Some(overload) = overload {
            return self.call_overload(overload, callee_span, &args, trailing.as_ref(), span);
        }
        self.call_value(
            callee,
            callee_span,
            &args,
            trailing.as_ref(),
            in_place,
            dispatch,
            span,
        )
    }

    /// `object?.name(…)`, `call`, at `span` with `args` and `trailing`, of
    /// what `field` reads: the call, unless the object is `none`, when it
    /// gives `none`. `None` if `field` is not read with `?.`, or its object
    /// is never `none`, when it is an ordinary call.
    fn optional_call(
        &mut self,
        call: &CallExpr,
        field: &gcsl2_syntax::ast::FieldExpr,
        args: &[Arg],
        trailing: Option<&BlockExpr>,
        span: Span,
    ) -> Option<Typed> {
        field.question_dot()?;
        if field.computed().is_some() {
            return None;
        }
        let object_expr = field.object()?;
        let name_ref = field.field()?;
        let name = name_ref.text()?;
        let Some(object) = self.operand(&object_expr) else {
            // Check the arguments anyway, for their own errors.
            for arg in args {
                self.arg_value(arg, None);
            }
            if let Some(block) = trailing {
                self.expr(&Expr::Block(block.clone()));
            }
            return Some(Typed::ERROR);
        };
        self.note_receiver(&object_expr, &object.ty, true);
        if !object.ty.members().contains(&Ty::None) {
            // Read as a plain call, which reports the needless `?.`.
            let callee_span = self.span(field.syntax());
            let question_dot = field.question_dot().expect("checked above");
            let question_dot = Span::new(self.file, question_dot.text_range());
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
            let outer = self.method_callee.replace(callee_span);
            let callee = self
                .member(&object, &name, &name_ref, callee_span)
                .unwrap_or(Typed::ERROR);
            self.method_callee = outer;
            let dispatch = self.take_dispatch(callee_span);
            if self.recorder.is_some() {
                self.note_callee(&Expr::Field(field.clone()));
                self.note_calling(call);
            }
            if let Some(overload) = self.take_overload(callee_span) {
                return Some(self.call_overload(overload, callee_span, args, trailing, span));
            }
            if let Some(through) = self.take_through(callee_span) {
                return Some(self.call_through(&through, callee_span, args, trailing, span));
            }
            return Some(self.call_value(
                callee,
                callee_span,
                args,
                trailing,
                None,
                dispatch,
                span,
            ));
        }
        let callee_span = self.span(field.syntax());
        let slot = self.slot(object.node);
        let base = crate::expr::Operand {
            node: self.load(slot, object.span),
            ty: object.ty.subtract(&Ty::None),
            span: object.span,
        };
        let outer = self.method_callee.replace(callee_span);
        let callee = self
            .member(&base, &name, &name_ref, callee_span)
            .unwrap_or(Typed::ERROR);
        self.method_callee = outer;
        let dispatch = self.take_dispatch(callee_span);
        if self.recorder.is_some() {
            self.note_callee(&Expr::Field(field.clone()));
            self.note_calling(call);
        }
        // The call, and its arguments, run only if the object is not `none`.
        let mark = self.steps_mark();
        let overload = self.take_overload(callee_span);
        let call = self.lazily(false, span, |this| match overload {
            Some(overload) => this.call_overload(overload, callee_span, args, trailing, span),
            None => this.call_value(callee, callee_span, args, trailing, None, dispatch, span),
        });
        let Some(call_node) = call.node else {
            return Some(Typed {
                node: None,
                ty: Ty::union([call.ty, Ty::None]),
            });
        };
        let value = self.load(slot, object.span);
        let is_none = self.add(
            NodeKind::Is(vec![gcsl2_runtime::ir::TypeTest::None], value),
            span,
        );
        let none = self.add(NodeKind::Const(Value::None), span);
        let node = self.add(
            NodeKind::If {
                condition: is_none,
                branches: [none, call_node],
            },
            span,
        );
        let typed = Typed::new(node, Ty::union([call.ty, Ty::None]));
        Some(self.step_if_stepped(mark, typed, span))
    }

    /// A call at `span` of `callee`, the value of what is written at
    /// `callee_span`, with `args` and `trailing`. `in_place` is the state of
    /// the call-only parameter it is, if it is one, and `dispatch` the
    /// method found while the program runs it is, if its call must check
    /// its arguments.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn call_value(
        &mut self,
        callee: Typed,
        callee_span: Span,
        args: &[Arg],
        trailing: Option<&BlockExpr>,
        in_place: Option<BindingId>,
        dispatch: Option<crate::traits::Dispatch>,
        span: Span,
    ) -> Typed {
        let callee_binding = self.callee_binding.take();
        let callee_operation = std::mem::take(&mut self.callee_operation);
        let callee_shown = self.callee_shown.take();
        if let Some(def) = callee_binding.and_then(|binding| self.scopes.bindings[binding.0].def) {
            self.note_def_call(def);
        }
        let site = self.calling();
        let function = match callee.ty.unfold() {
            Ty::Function(function) => function.clone(),
            Ty::Lambda(lambda) => {
                let lambda = lambda.clone();
                return self.call_lambda(&lambda, callee, args, trailing, site.as_ref(), span);
            }
            Ty::Error | Ty::Never => {
                // Check the arguments anyway, for their own errors.
                for arg in args {
                    self.arg_value(arg, None);
                }
                if let Some(block) = trailing {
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
                for arg in args {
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
                let diagnostic = if crate::ty::has_lambda(other) {
                    diagnostic
                        .with_note(
                            "it can be one of several lambdas checked at each call, and a call must know which one to check",
                        )
                        .with_help("write the types of the lambdas' parameters")
                } else {
                    diagnostic
                };
                self.report(self.blame(diagnostic, &[callee_span]));
                return Typed::ERROR;
            }
        };

        let mut spreads = self.spreads(args);
        if let Some(call) = &site {
            self.note_call_site(call, &function, Vec::new(), args, &spreads, span);
        }
        let shown = function.to_string();
        let Some(given) = self.match_args(&function, &shown, args, trailing, &spreads, span) else {
            for arg in args {
                if !matches!(arg, Arg::Spread(_)) {
                    self.arg_value(arg, None);
                }
            }
            let ty = if function.type_params.is_empty() {
                function.result.clone()
            } else {
                Ty::Error
            };
            return Typed { node: None, ty };
        };
        // A generic definition's call gives its type parameters types.
        let function = if function.type_params.is_empty() {
            function
        } else {
            match self.instantiate(&function, &given, &spreads, span) {
                Some(function) => {
                    if site.is_some() {
                        self.note_instantiated(span, &function);
                    }
                    function
                }
                None => {
                    for (param, given) in function.params.iter().zip(given) {
                        let mut state = StateArg::Unchanged;
                        let param = ParamTy {
                            ty: Ty::Error,
                            ..param.clone()
                        };
                        self.give(&param, given, &mut spreads, false, &mut state);
                    }
                    return Typed::ERROR;
                }
            }
        };
        let mut ok = callee.node.is_some();
        let mut slots: Vec<Option<crate::SlotAt>> = Vec::with_capacity(given.len());
        let mut omitted: Vec<bool> = Vec::with_capacity(given.len());
        // What each call-only parameter is given: the state its calls take.
        let mut states: Vec<StateArg> = Vec::new();
        let mut given_args: Vec<crate::failure::GivenArg> = Vec::with_capacity(given.len());
        for (param, given) in function.params.iter().zip(given) {
            let call_only = is_call_only(param);
            let mut state = StateArg::Unchanged;
            self.last_given = None;
            let given_span = match &given {
                Given::One(arg) => Some(self.span(arg.syntax())),
                Given::Block(block) => Some(self.span(block.syntax())),
                Given::Nothing | Given::Rest(_) => None,
            };
            let (slot, mut fine, left_out) =
                self.give(param, given, &mut spreads, call_only, &mut state);
            // A host runs a callable it is given by a request of its own, and
            // a primitive of the runtime, such as a list's `filter`, keeps it
            // to call later, so a change it made to its caller's bindings
            // could not come back.
            if let Some(provider) = callee_operation
                && let (StateArg::Changes(changed), Some(at)) = (&state, given_span)
            {
                let names: Vec<String> = changed
                    .iter()
                    .map(|(id, _)| quoted(&self.scopes.bindings[id.0].name))
                    .collect();
                // The primitive, named as it was called: a list's `map`, an
                // object's `mapValues`.
                let shown = callee_shown
                    .as_deref()
                    .map_or_else(|| "this method".to_owned(), |name| format!("`{name}`"));
                let (message, note) = match provider {
                    crate::operation::Provider::Builtin => (
                        format!(
                            "a lambda that changes its caller's bindings cannot be given to {shown}"
                        ),
                        format!(
                            "{shown} keeps the lambda and calls it when what it makes is needed, so what the lambda changes could not come back"
                        ),
                    ),
                    _ => (
                        "a lambda that changes its caller's bindings cannot be given to an operation"
                            .to_owned(),
                        "a host runs a callable it is given by a request of its own, so what the lambda changes could not come back"
                            .to_owned(),
                    ),
                };
                self.report(
                    Diagnostic::error(message, at)
                        .with_primary_label(format!("this changes {}", names.join(", ")))
                        .with_note(note),
                );
                fine = false;
            }
            given_args.push(
                self.last_given
                    .take()
                    .unwrap_or(crate::failure::GivenArg::Nothing),
            );
            if call_only {
                states.push(state);
            }
            ok &= fine;
            slots.push(slot);
            omitted.push(left_out);
        }
        let ty = function.result.clone();
        if !ok {
            return Typed { node: None, ty };
        }
        let throws = self.call_throws(&function, &given_args, in_place.or(callee_binding));
        // An ordered call is a step of the code it is in: see `steps`.
        let stepped = self.call_ordered(&function, &given_args, in_place.is_some(), span);
        let mut callee_node = callee.node.expect("checked above");
        let given_slots = slots.clone();
        let mut args: Vec<Option<gcsl2_runtime::ir::SlotRef>> = slots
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
        // A method found while the program runs that takes `This` checks
        // that what it is given is of the type of the one it found.
        if let Some(dispatch) = dispatch {
            callee_node = self.checked_dispatch(dispatch, &args, &given_slots, span);
        }
        // A function with call-only parameters takes the state of each,
        // and gives its result with the states its calls of them left.
        for state in &states {
            let Some(slot) = self.state_before(state, span) else {
                return Typed { node: None, ty };
            };
            args.push(Some(self.slot_ref(slot)));
        }
        if let Some(state) = in_place {
            return self.call_in_place(
                callee_node,
                args,
                state,
                &states,
                ty,
                throws,
                stepped,
                span,
            );
        }
        if states.is_empty() {
            let node = self.add(
                NodeKind::Call {
                    callee: callee_node,
                    args,
                },
                span,
            );
            self.mark_fails(node, throws);
            let typed = Typed::new(node, ty);
            return if stepped {
                self.step(typed, span)
            } else {
                typed
            };
        }
        let node = self.add(
            NodeKind::Call {
                callee: callee_node,
                args,
            },
            span,
        );
        self.mark_fails(node, throws);
        let call = self.slot(node);
        if stepped {
            self.step_slot(call, span);
        }
        for (index, state) in states.iter().enumerate() {
            let index = u32::try_from(index + 1).expect("fewer than 2 ** 32 parameters");
            self.state_after(state, call, index, span);
        }
        let call = self.load(call, span);
        Typed::new(self.add(NodeKind::Field(call, 0), span), ty)
    }

    /// The lists spread among a call's arguments, `args`, each checked:
    /// its type says how many parameters it fills.
    pub(crate) fn spreads(&mut self, args: &[Arg]) -> HashMap<TextRange, Spreading> {
        let mut spreads: HashMap<TextRange, Spreading> = HashMap::new();
        for arg in args {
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
        spreads
    }

    /// A call of a call-only parameter, whose state is held in `state`:
    /// it takes the state, and leaves a new one. If the parameter takes
    /// call-only parameters itself, `states` says what each is given, and
    /// `args` ends with their states; its result comes with the states
    /// its calls of them left. If `stepped`, the call is a step of the code
    /// it is in.
    #[allow(clippy::too_many_arguments)]
    fn call_in_place(
        &mut self,
        callee: gcsl2_runtime::ir::NodeId,
        args: Vec<Option<gcsl2_runtime::ir::SlotRef>>,
        state: BindingId,
        states: &[StateArg],
        ty: Ty,
        throws: bool,
        stepped: bool,
        span: Span,
    ) -> Typed {
        let Some(before) = self.scopes.bindings[state.0].current.slot else {
            return Typed { node: None, ty };
        };
        self.scopes.bindings[state.0].current.read = true;
        let before = self.slot_ref(before);
        let node = self.add(
            NodeKind::CallInPlace {
                callee,
                args,
                state: before,
            },
            span,
        );
        self.mark_fails(node, throws);
        let call = self.slot(node);
        let load = self.load(call, span);
        let after = self.add(NodeKind::Field(load, 1), span);
        let after = self.slot(after);
        let version = self.version(Some(after), Ty::Any, span);
        self.set_version(state, version);
        let load = self.load(call, span);
        let value = self.add(NodeKind::Field(load, 0), span);
        // A callable that changes nothing gives its result only when it is
        // needed, so a step needs the result, not the call.
        if states.is_empty() {
            let typed = Typed::new(value, ty);
            return if stepped {
                self.step(typed, span)
            } else {
                typed
            };
        }
        let value = self.slot(value);
        if stepped {
            self.step_slot(value, span);
        }
        for (index, state) in states.iter().enumerate() {
            let index = u32::try_from(index + 1).expect("fewer than 2 ** 32 parameters");
            self.state_after(state, value, index, span);
        }
        let load = self.load(value, span);
        Typed::new(self.add(NodeKind::Field(load, 0), span), ty)
    }

    /// The slot holding the state a call-only parameter is given before a
    /// call: the values of the bindings an in-place lambda changes, the
    /// caller's own state for a call-only parameter it passes on, or an
    /// empty object. `None` if a value is wrong.
    fn state_before(&mut self, state: &StateArg, span: Span) -> Option<SlotAt> {
        match state {
            StateArg::Unchanged => {
                let node = pair_object(self, &[], span);
                Some(self.slot(node))
            }
            StateArg::Changes(carried) => {
                let slots: Option<Vec<SlotAt>> = carried
                    .iter()
                    .map(|(id, _)| {
                        let current = &mut self.scopes.bindings[id.0].current;
                        current.read = true;
                        current.slot
                    })
                    .collect();
                let node = pair_object(self, &slots?, span);
                Some(self.slot(node))
            }
            StateArg::PassedOn(id) => {
                let current = &mut self.scopes.bindings[id.0].current;
                current.read = true;
                current.slot
            }
        }
    }

    /// Gives the bindings a call-only parameter's state stands for their
    /// values after the call in slot `call`, whose field `index` holds the
    /// state its calls of the parameter left.
    fn state_after(&mut self, state: &StateArg, call: SlotAt, index: u32, span: Span) {
        let field = |this: &mut Self| {
            let load = this.load(call, span);
            this.add(NodeKind::Field(load, index), span)
        };
        match state {
            StateArg::Unchanged => {}
            StateArg::Changes(carried) => {
                for (position, (id, ty)) in carried.iter().enumerate() {
                    let state = field(self);
                    let position = u32::try_from(position).expect("fewer than 2 ** 32 bindings");
                    let node = self.add(NodeKind::Field(state, position), span);
                    let slot = self.slot(node);
                    let mut version = self.version(Some(slot), ty.clone(), span);
                    version.assigned = Arc::new([crate::block::Assigned {
                        span,
                        ty: ty.clone(),
                    }]);
                    version.read = true;
                    self.scopes.bindings[id.0].assigned = true;
                    self.set_version(*id, version);
                }
            }
            StateArg::PassedOn(id) => {
                let node = field(self);
                let slot = self.slot(node);
                let version = self.version(Some(slot), Ty::Any, span);
                self.set_version(*id, version);
            }
        }
    }

    /// Checks an argument's value, for its own errors, where a value of
    /// type `expected` is wanted, if one is.
    pub(crate) fn arg_value(&mut self, arg: &Arg, expected: Option<&Ty>) -> Typed {
        let expr = match arg {
            Arg::Positional(expr) => Some(expr.clone()),
            Arg::Named(named) => named.value(),
            Arg::Spread(spread) => spread.value(),
        };
        if let Some(expr) = &expr
            && let Some(typed) = self.take_prechecked(expr.syntax().text_range())
        {
            return typed;
        }
        match (expr, expected) {
            (Some(expr), Some(expected)) => self.expr_expecting(&expr, expected),
            (Some(expr), None) => self.expr(&expr),
            (None, _) => Typed::ERROR,
        }
    }

    /// Matches a call's arguments to `function`'s parameters: positional
    /// ones in order to the parameters that allow them, named ones by
    /// name, the trailing block to the last positional parameter,
    /// and those left to a rest parameter. `None`, having reported it, if
    /// they do not match. Diagnostics show the callable as `shown`.
    pub(crate) fn match_args(
        &mut self,
        function: &FnTy,
        shown: &str,
        args: &[Arg],
        trailing: Option<&BlockExpr>,
        spreads: &HashMap<TextRange, Spreading>,
        span: Span,
    ) -> Option<Vec<Given>> {
        let params = &function.params;
        let mut given: Vec<Option<Given>> = params.iter().map(|_| None).collect();
        let positional: Vec<usize> = (0..params.len())
            .filter(|&index| params[index].allows_position(index))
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
                .with_note(format!("it is `{shown}`")),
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
                            .with_note(format!("it is `{shown}`"));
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
                                    .with_note(format!("it is given to `{shown}`")),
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
                            .with_note(format!("it is `{shown}`")),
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
                        .with_note(format!("it is `{shown}`"));
                        if params.iter().skip(1).any(|param| param.default) {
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
            self.report(Diagnostic::error(message, span).with_note(format!("it calls `{shown}`")));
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
    ///
    /// A call-only parameter's argument runs in place: a lambda written
    /// there can change the bindings around it, which `state` records, as
    /// it does a call-only parameter of the caller's that is passed on.
    pub(crate) fn give(
        &mut self,
        param: &ParamTy,
        given: Given,
        spreads: &mut HashMap<TextRange, Spreading>,
        call_only: bool,
        state: &mut StateArg,
    ) -> (Option<SlotAt>, bool, bool) {
        match given {
            Given::Nothing => (None, true, true),
            Given::One(arg) => {
                let (typed, span, wrapped) = match &arg {
                    Arg::Spread(spread) => {
                        // One item of a tuple: spreading a tuple gives each
                        // of its items to a parameter of its own.
                        return self.give_spread_item(param, spread, spreads);
                    }
                    _ => {
                        let span = self.span(arg.syntax());
                        let value = match &arg {
                            Arg::Positional(expr) => Some(expr.clone()),
                            Arg::Named(named) => named.value(),
                            Arg::Spread(_) => None,
                        };
                        let wrapped = value
                            .as_ref()
                            .is_some_and(|value| self.wraps(&param.ty, value, span));
                        let typed = match value.as_ref().map(unparenthesized) {
                            Some(value) if wrapped => {
                                let (typed, carried) = self.wrap(&value, param, span, call_only);
                                if !carried.is_empty() {
                                    *state = StateArg::Changes(carried);
                                }
                                typed
                            }
                            Some(Expr::Lambda(lambda)) if call_only => match lambda_body(&lambda) {
                                Some(body) => {
                                    let span = self.span(lambda.syntax());
                                    let (typed, carried) = self.lambda_from(
                                        lambda.params(),
                                        body,
                                        Some(&param.ty),
                                        span,
                                        true,
                                    );
                                    if !carried.is_empty() {
                                        *state = StateArg::Changes(carried);
                                    }
                                    typed
                                }
                                None => Typed::ERROR,
                            },
                            Some(Expr::Name(name)) if call_only => {
                                // Passing a call-only parameter on passes its
                                // state on too.
                                let found = name
                                    .text()
                                    .and_then(|text| self.scopes.lookup(&text))
                                    .and_then(|(id, _)| self.scopes.bindings[id.0].call_only);
                                if let Some(own) = found {
                                    self.call_only_ok = Some(name.syntax().text_range());
                                    *state = StateArg::PassedOn(own);
                                }
                                let typed = self.arg_value(&arg, Some(&param.ty));
                                self.call_only_ok = None;
                                self.settle(typed, &param.ty, span)
                            }
                            _ => {
                                let typed = self.arg_value(&arg, Some(&param.ty));
                                self.settle(typed, &param.ty, span)
                            }
                        };
                        (typed, span, wrapped)
                    }
                };
                let param_binding = match &arg {
                    Arg::Positional(Expr::Name(name)) => name
                        .text()
                        .and_then(|text| self.scopes.lookup(&text))
                        .map(|(id, _)| id)
                        .filter(|id| self.is_callable_param(*id)),
                    _ => None,
                };
                self.last_given = Some(match param_binding {
                    Some(binding) => crate::failure::GivenArg::Param(binding),
                    None => crate::failure::GivenArg::Value(typed.ty.clone()),
                });
                let fine = if wrapped {
                    self.check_wrapped(param, &typed, span)
                } else {
                    self.check_arg(param, &typed, &arg, span)
                };
                let typed = if fine {
                    self.at_call(typed, &param.ty, span)
                } else {
                    typed
                };
                let slot = typed.node.filter(|_| fine).map(|node| self.slot(node));
                (slot, fine && slot.is_some(), false)
            }
            Given::Block(block) => {
                let span = self.span(block.syntax());
                let typed = if matches!(param.ty, Ty::Function(_)) {
                    let (typed, carried) = self.lambda_from(
                        block.params(),
                        BodySyntax::Expr(Expr::Block(block.clone())),
                        Some(&param.ty),
                        span,
                        call_only,
                    );
                    if !carried.is_empty() {
                        *state = StateArg::Changes(carried);
                    }
                    typed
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
                    match self.take_prechecked(block.syntax().text_range()) {
                        Some(typed) => typed,
                        None => self.expr(&Expr::Block(block.clone())),
                    }
                };
                self.last_given = Some(crate::failure::GivenArg::Value(typed.ty.clone()));
                let thunk = matches!(&param.ty, Ty::Function(function) if function.thunk);
                let fine = if typed.ty.fits_converting(&param.ty) {
                    true
                } else if thunk && block.params().is_none() {
                    self.check_wrapped(param, &typed, span)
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
                            let value = match arg {
                                Arg::Positional(expr) => Some(expr.clone()),
                                Arg::Named(named) => named.value(),
                                Arg::Spread(_) => None,
                            };
                            let wrapped = value
                                .as_ref()
                                .is_some_and(|value| self.wraps(&param.ty, value, span));
                            let checked = match value.as_ref().map(unparenthesized) {
                                Some(value) if wrapped => {
                                    let typed = self.wrap(&value, &item_param, span, false).0;
                                    self.check_wrapped(&item_param, &typed, span)
                                        .then_some(typed)
                                }
                                _ => {
                                    let typed = self.arg_value(arg, Some(&param.ty));
                                    let typed = self.settle(typed, &param.ty, span);
                                    self.check_arg(&item_param, &typed, arg, span)
                                        .then_some(typed)
                                }
                            };
                            let Some(typed) = checked else {
                                fine = false;
                                continue;
                            };
                            let typed = self.at_call(typed, &param.ty, span);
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
    pub(crate) fn give_spread_item(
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

    /// `typed`, an argument that fits `param`, converted where the call is
    /// to `param`, the type the call sees its parameter as. The callee
    /// converts it to its own parameter's type too, but a generic
    /// definition's body cannot: it does not know the type its call gives.
    /// A callable is given as it is.
    fn at_call(&mut self, typed: Typed, param: &Ty, span: Span) -> Typed {
        if matches!(param.unfold(), Ty::Function(_)) || typed.ty == Ty::Error {
            return typed;
        }
        match self.convert(typed.clone(), param, span) {
            Some(converted) => converted,
            None => typed,
        }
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
        let Some(read) = self.reads.get(&span) else {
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

    /// Whether the argument `value`, written at `span` and given to a
    /// parameter of type `param`, is wrapped: whether `param` was written
    /// `Thunk<R>`, and `value` is not a thunk already, a callable that
    /// takes no arguments, which is passed as it is. A lambda never is
    /// wrapped. An expression that could give a callable is checked on
    /// trial, as the body of a lambda, to find out without changing
    /// anything; one that cannot is wrapped without.
    pub(crate) fn wraps(&mut self, param: &Ty, value: &Expr, span: Span) -> bool {
        if !matches!(param, Ty::Function(function) if function.thunk) {
            return false;
        }
        // A generic call checked it already, having found it is not.
        let range = value.syntax().text_range();
        if self.prechecked.iter().any(|(checked, _)| *checked == range) {
            return false;
        }
        let value = unparenthesized(value);
        let takes_nothing = |ty: &Ty| {
            matches!(ty.unfold(), Ty::Function(given)
                if given.params.iter().all(|param| param.default || param.rest))
        };
        // A name's type is known without checking it, unless it is a
        // definition not checked yet.
        if let Expr::Name(name) = &value
            && let Some((id, _)) = name.text().and_then(|text| self.scopes.lookup(&text))
            && self.scopes.bindings[id.0].current.ty != Ty::Error
        {
            return !takes_nothing(&self.scopes.bindings[id.0].current.ty.clone());
        }
        match &value {
            Expr::Lambda(_) => false,
            Expr::Name(_)
            | Expr::Field(_)
            | Expr::Call(_)
            | Expr::Index(_)
            | Expr::If(_)
            | Expr::Match(_)
            | Expr::Try(_)
            | Expr::Generic(_)
            | Expr::Path(_)
            | Expr::Ascribe(_)
            | Expr::Block(_) => {
                // In place, so that a call-only parameter read in it is
                // read as it would be where it is written.
                let checkpoint = self.checkpoint();
                let (typed, _) =
                    self.lambda_from(None, BodySyntax::Expr(value.clone()), None, span, true);
                self.restore(checkpoint);
                let Ty::Function(wrapper) = &typed.ty else {
                    return true;
                };
                !takes_nothing(&wrapper.result)
            }
            _ => true,
        }
    }

    /// `value`, written at `span`, wrapped to be given to `param`, a
    /// parameter of a thunk type: the body of a lambda with no parameters,
    /// which runs it each time it is called. It runs in place if the
    /// parameter is `call_only`, and can change the bindings around it,
    /// which are returned with their types after it, as a lambda's are. A
    /// `return` in it is an error: see [`Checker::return_expr`].
    pub(crate) fn wrap(
        &mut self,
        value: &Expr,
        param: &ParamTy,
        span: Span,
        call_only: bool,
    ) -> (Typed, Vec<(BindingId, Ty)>) {
        let outer = self.wrapped_thunk.replace((span, param.name.clone()));
        let wrapped = self.lambda_from(
            None,
            BodySyntax::Expr(value.clone()),
            Some(&param.ty),
            span,
            call_only,
        );
        self.wrapped_thunk = outer;
        wrapped
    }

    /// Checks that a wrapped argument, `typed`, at `span`, fits `param`,
    /// a parameter of a thunk type, saying what is wrong in terms of the
    /// expression written rather than of the lambda it became. Returns
    /// whether it is right.
    pub(crate) fn check_wrapped(&mut self, param: &ParamTy, typed: &Typed, span: Span) -> bool {
        if typed.ty == Ty::Error {
            return false;
        }
        if typed.ty.fits_converting(&param.ty) {
            return true;
        }
        let Ty::Function(wanted) = &param.ty else {
            unreachable!("only an argument to a thunk is wrapped");
        };
        let (given, ordered) = match &typed.ty {
            Ty::Function(given) => (given.result.clone(), given.ordered),
            other => (other.clone(), false),
        };
        let diagnostic = if ordered && given.fits_converting(&wanted.result) {
            Diagnostic::error(
                format!(
                    "this is ordered, but {} is `{}`, which takes only unordered code",
                    param_name(param, 0),
                    param.ty
                ),
                span,
            )
            .with_help(format!(
                "a parameter that takes ordered code is written `() -> {}`",
                wanted.result
            ))
        } else {
            Diagnostic::error(
                format!(
                    "this is {}, but {} is `{}`",
                    given.with_article(),
                    param_name(param, 0),
                    param.ty
                ),
                span,
            )
            .with_primary_label(format!("this is {}", given.with_article()))
        };
        let diagnostic = diagnostic.with_note(
            "an argument given to a `Thunk` parameter is not computed where it is written: it runs each time the thunk is called",
        );
        self.report(self.blame(diagnostic, &[span]));
        false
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
                if expected.iter().any(|object| object.takes(name)) {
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
        let diagnostic = match crate::ty::escaping_note(&typed.ty, &param.ty) {
            Some(note) => diagnostic.with_note(note),
            None => diagnostic,
        };
        self.report(self.blame(diagnostic, &[span]));
        false
    }
}

/// An object of the values in `slots`, in order, whose fields are named by
/// their positions: how a call gives its result with the state it leaves.
fn pair_object(checker: &mut Checker, slots: &[SlotAt], span: Span) -> gcsl2_runtime::ir::NodeId {
    let names: Vec<gcsl2_runtime::FieldName> = (0..slots.len())
        .map(|index| crate::ty::field_name(&Arc::from(index.to_string())))
        .collect();
    let fields = slots
        .iter()
        .map(|slot| gcsl2_runtime::ir::FieldSource::Slot(checker.slot_ref(*slot)))
        .collect();
    checker.add(
        NodeKind::Object(gcsl2_runtime::ir::ObjectNode {
            keys: Box::default(),
            dynamic: Vec::new(),
            shape: Arc::new(gcsl2_runtime::Shape::new(names)),
            spreads: Vec::new(),
            fields,
            definitions: None,
        }),
        span,
    )
}

/// What a call-only parameter is given, as far as its state goes.
pub(crate) enum StateArg {
    /// A callable that changes nothing.
    Unchanged,
    /// A lambda that changes these bindings, with their types at its
    /// start.
    Changes(Vec<(BindingId, Ty)>),
    /// The caller's own call-only parameter, whose state is in this hidden
    /// binding.
    PassedOn(BindingId),
}

/// Whether `param` is call-only: a callable parameter that is not
/// `escaping`. A callable given to one runs in place.
pub(crate) fn is_call_only(param: &ParamTy) -> bool {
    matches!(param.ty, Ty::Function(_)) && !param.escaping && !param.rest
}

/// How many methods of one name [`Declared::callees`] lists, at most: a
/// name more `impl`s give than this is left for checking to ask for.
///
/// [`Declared::callees`]: crate::Declared::callees
const MAX_CALLEE_METHODS: usize = 8;

impl crate::Declared {
    /// The other units unit `unit`'s statements may read a field of, found
    /// from the names they read, which declaring found, without checking
    /// them: a unit read through an import of it, as in `near.total`, and a
    /// directory above whose statements bind a name they read. In the order
    /// first named. Its definitions' bodies are not looked at: they have
    /// callees of their own, and [`units_reached`](Self::units_reached)
    /// adds what they read. A computation that checks the statements alone asks for these
    /// units' answers first, so that one not known yet costs it no checking.
    pub fn units_read(&self, unit: UnitId) -> Vec<UnitId> {
        let mut found = Vec::new();
        let mut chain = Vec::new();
        let mut at = Some(unit);
        while let Some(unit) = at {
            chain.push(unit);
            at = self.modules.unit(unit).parent;
        }
        let mut add = |other: UnitId| {
            if other != unit && !found.contains(&other) {
                found.push(other);
            }
        };
        let files: Vec<gcsl2_diagnostics::FileId> = self
            .modules
            .unit(unit)
            .files
            .iter()
            .map(|file| file.file)
            .collect();
        for name in &self.units[unit.index()].declarations.reads {
            for &owner in &chain {
                let state = &self.units[owner.index()];
                let scope = state.scope.as_ref();
                // Privately to any of its files, or publicly.
                let private = scope.and_then(|scope| {
                    files
                        .iter()
                        .find_map(|file| scope.private.get(file)?.get(name))
                });
                let binding = private.or_else(|| scope.and_then(|scope| scope.names.get(name)));
                if let Some(binding) = binding {
                    if let Some(crate::module::Imported::Unit(imported)) =
                        self.imported.get(binding)
                    {
                        add(*imported);
                    }
                    break;
                }
                if state.public.contains_key(name) {
                    add(owner);
                    break;
                }
            }
        }
        found
    }

    /// The other top-level definitions `definition` may use, found from its
    /// syntax alone, without checking it: those that each name it reads
    /// means at its unit's top level, its own unit's or one above it,
    /// directly or through an import; those named by a field read through
    /// an import of a unit; and the methods of each name it reads that
    /// fewer than `MAX_CALLEE_METHODS` `impl`s give. In the order they
    /// are first named, without `definition` itself.
    ///
    /// It can list one it does not use, as one whose name a local hides,
    /// and leave out one it does, as a method of a name many `impl`s give.
    /// A computation that checks `definition` alone asks for these first,
    /// before it checks anything: so that one its engine cannot compute
    /// inside it, which it must give up for, costs it no checking. See
    /// [`crate::Declared::check_definition`].
    pub fn callees(&self, definition: Definition) -> Vec<Definition> {
        self.callees_and_units(definition).0
    }

    /// The callees of `definition`, as [`callees`](Self::callees) finds
    /// them, and the other units whose fields its body may read, as
    /// [`units_read`](Self::units_read) finds a unit's statements', with a
    /// unit a name it reads is imported from: found in one walk of its
    /// body.
    pub(crate) fn callees_and_units(
        &self,
        definition: Definition,
    ) -> (Vec<Definition>, Vec<UnitId>) {
        let def = &self.defs[definition.0];
        let Some(unit) = def.unit else {
            return (Vec::new(), Vec::new());
        };
        let mut units: Vec<UnitId> = Vec::new();
        let mut add_unit = |other: UnitId| {
            if !units.contains(&other) {
                units.push(other);
            }
        };
        let mut owners = Vec::new();
        let mut at = Some(unit);
        while let Some(unit) = at {
            owners.push(unit);
            at = self.modules.unit(unit).parent;
        }
        let file = def.syntax.span().file;
        let mut chain = Vec::new();
        let mut at = Some(unit);
        while let Some(unit) = at {
            if let Some(scope) = &self.units[unit.index()].scope {
                chain.push(scope);
            }
            at = self.modules.unit(unit).parent;
        }
        // As `Scopes::in_scope` finds a name at a unit's top level, from
        // `file`.
        let lookup = |name: &str| {
            chain.iter().find_map(|scope| {
                let public = scope.names.get(name).copied();
                let private = scope
                    .private
                    .get(&file)
                    .and_then(|names| names.get(name))
                    .copied();
                match (public, private) {
                    (Some(public), Some(private))
                        if public > private && self.bindings[public.0].name_span.file == file =>
                    {
                        Some(public)
                    }
                    (public, None) => public,
                    (_, private) => private,
                }
            })
        };
        let declared_in = |unit: UnitId, name: &str| {
            let binding = self.units[unit.index()]
                .scope
                .as_ref()?
                .names
                .get(name)
                .copied()?;
            self.bindings[binding.0].def
        };
        let mut found = Vec::new();
        let mut seen = std::collections::HashSet::from([definition]);
        let mut add = |id: DefId| {
            if self.defs[id.0].is_top_level() && seen.insert(Definition(id.0)) {
                found.push(Definition(id.0));
            }
        };
        // A name's text, without backticks, from its token, which holds it.
        let text = |token: &gcsl2_syntax::SyntaxToken| {
            name::text(token.kind(), token.text())
                .ok()
                .map(str::to_owned)
        };
        let root = self.files[&file].syntax();
        let node = def.syntax.ptr.to_node(&root);
        // Each name read, whether as a name or as a field's, once. The body
        // is read from its green tree, since a walk of its syntax nodes
        // would make each of them, which cost more than the rest of the
        // walk: only a field read is made a syntax node.
        let mut names: Vec<(gcsl2_syntax::SyntaxKind, &str)> = Vec::new();
        for each in GreenRef::of(&node).descendants() {
            match each.kind() {
                gcsl2_syntax::SyntaxKind::NameRef => {
                    if let Some((kind, name)) = each.first_token()
                        && !names.iter().any(|(_, seen)| *seen == name)
                    {
                        names.push((kind, name));
                    }
                }
                // A field read through an import of a unit.
                gcsl2_syntax::SyntaxKind::FieldExpr => {
                    let Some(Expr::Field(field)) = Expr::cast(each.to_node()) else {
                        continue;
                    };
                    let Some(Expr::Name(object)) = field.object() else {
                        continue;
                    };
                    let imported = text(&object.token())
                        .and_then(|object| lookup(&object))
                        .and_then(|binding| self.imported.get(&binding));
                    if let Some(crate::module::Imported::Unit(unit)) = imported
                        && let Some(name) = field.field().and_then(|name| text(&name.token()))
                        && let Some(id) = declared_in(*unit, &name)
                    {
                        add(id);
                    }
                }
                _ => {}
            }
        }
        for &(kind, name) in &names {
            let Ok(name) = name::text(kind, name) else {
                continue;
            };
            // The unit whose field the name may be, as `units_read` finds a
            // statement's, or the one it is imported from.
            for &owner in &owners {
                let state = &self.units[owner.index()];
                let binding = state.scope.as_ref().and_then(|scope| {
                    scope
                        .private
                        .get(&file)
                        .and_then(|names| names.get(name))
                        .or_else(|| scope.names.get(name))
                });
                if let Some(binding) = binding {
                    if let Some(
                        crate::module::Imported::Unit(other)
                        | crate::module::Imported::Name(other, _),
                    ) = self.imported.get(binding)
                    {
                        add_unit(*other);
                    }
                    break;
                }
                if state.public.contains_key(name) {
                    add_unit(owner);
                    break;
                }
            }
            if let Some(binding) = lookup(name) {
                if let Some(id) = self.bindings[binding.0].def {
                    add(id);
                } else if let Some(crate::module::Imported::Name(unit, name)) =
                    self.imported.get(&binding)
                    && let Some(id) = declared_in(*unit, name)
                {
                    add(id);
                }
            }
            let methods = self.methods.get(name).map_or(&[][..], Vec::as_slice);
            if methods.len() <= MAX_CALLEE_METHODS {
                for method in methods {
                    add(method.source);
                }
            }
            let statics = self.statics.get(name).map_or(&[][..], Vec::as_slice);
            if statics.len() <= MAX_CALLEE_METHODS {
                for &index in statics {
                    for method in &self.impls[index].methods {
                        if *method.name == *name {
                            add(method.source);
                        }
                    }
                }
            }
        }
        (found, units)
    }
}

/// A lambda's body, if it has one.
pub(crate) fn lambda_body(lambda: &LambdaExpr) -> Option<BodySyntax> {
    match lambda.assignment() {
        Some(assignment) => Some(BodySyntax::Assignment(assignment)),
        None => lambda.body().map(BodySyntax::Expr),
    }
}

/// `expr` without the parentheses around it.
pub(crate) fn unparenthesized(expr: &Expr) -> Expr {
    match expr {
        Expr::Paren(paren) => paren
            .expr()
            .map_or_else(|| expr.clone(), |inner| unparenthesized(&inner)),
        other => other.clone(),
    }
}

/// A list spread among a call's arguments: its slot and type, and, for a
/// tuple, which of its items the next parameter it fills takes.
pub(crate) struct Spreading {
    pub(crate) slot: Option<SlotAt>,
    pub(crate) ty: Ty,
    pub(crate) next: usize,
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
