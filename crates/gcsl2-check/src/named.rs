//! Type declarations, and the names of types.
//!
//! Types and values share one namespace: a type's name is a binding like
//! any other, found by the same rules. The built-in types, such as `Int`
//! and `List`, are bindings of a scope around the file's.
//!
//! A block's type declarations, like its definitions, can be used anywhere
//! in it, before or after they are declared. When a block begins, each is
//! declared, and then what each means is worked out, in the block's scope,
//! so that they can refer to each other and to themselves. A type can
//! refer to itself only through a structure, such as a field or a list's
//! items: `type Tree = { children: List<Tree> }` holds trees, but `type A
//! = A | Int` names nothing, and is reported.
//!
//! # A type is where it is written
//!
//! A type declaration, and a type parameter, is one type wherever and
//! however often it is checked: the body of a loop, which is checked on
//! trial until the types of its bindings settle, declares the types
//! written in it each time, and each time gets the same ones. So a value of
//! a type declared in a loop's body, kept from one iteration to the next,
//! has one type, as it would if the type were declared outside. The
//! checker keeps each by where it is written: see
//! [`Checker::type_def_at`] and [`Checker::type_var_at`].

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use gcsl2_diagnostics::{Diagnostic, Span};
use gcsl2_runtime::ir::NodeKind;
use gcsl2_syntax::ast::{
    BlockExpr, ConstructExpr, Expr, ListItem, NameRef, Path, Stmt, TypeDecl, TypeExpr,
    TypeParamList,
};
use gcsl2_syntax::name;

use crate::block::{BindingId, BindingInfo};
use crate::expr::quoted;
use crate::suggest::similar;
use crate::ty::{
    AppliedAlias, DeclId, DefKind, FnTy, NamedTy, ObjectTy, Role, TypeDef, TypeVar, Visits,
};
use crate::{Checker, Ty, Typed};

/// What a binding that names a type names.
#[derive(Clone, Debug)]
pub(crate) enum TypeBinding {
    /// A type that takes no types, such as `Int`, or a type parameter.
    Plain(Ty),
    /// An impl parameter, or a `This` that depends on it, in a static initializer.
    StaticParameter,
    /// `List`, which takes the type of its items.
    List,
    /// `Type`, which can take the type its values fit inside.
    Type,
    /// `Thunk`, which takes the type of its result: `Thunk<R>` is
    /// `(): R`, written as a thunk.
    Thunk,
    /// A declared type.
    Decl(Arc<TypeDef>),
}

/// A type or a type parameter, kept by where it is written.
#[derive(Clone, Debug)]
pub(crate) enum Declared {
    Type(Arc<TypeDef>),
    Var(Arc<TypeVar>),
}

impl Checker<'_> {
    /// The type declared at `span` as `role`, which `make` makes, given its
    /// identity, the first time it is declared; and whether it was made
    /// now. See the [module documentation](self).
    pub(crate) fn type_def_at(
        &mut self,
        span: Span,
        role: Role,
        make: impl FnOnce(DeclId) -> TypeDef,
    ) -> (Arc<TypeDef>, bool) {
        let id = DeclId::At(span, role);
        if let Some(Declared::Type(def)) = self.declared_at.get(&id) {
            return (def.clone(), false);
        }
        let def = Arc::new(make(id.clone()));
        self.type_defs.own(def.clone());
        self.declared_at.insert(id, Declared::Type(def.clone()));
        (def, true)
    }

    /// The member `name` of the implicit enum `family`: one declaration for
    /// each enum and name, wherever a value of it is made. See
    /// [`TypeDef::implicit_member`].
    pub(crate) fn implicit_member(&mut self, family: &Arc<TypeDef>, name: &str) -> Arc<TypeDef> {
        let made = TypeDef::implicit_member(family.clone(), name);
        if let Some(member) = self.implicit_members.get(made.id()) {
            return member.clone();
        }
        let member = Arc::new(made);
        self.implicit_members
            .insert(member.id().clone(), member.clone());
        member
    }

    /// The type parameter named `name` written at `span` as `role`: see
    /// [`type_def_at`](Self::type_def_at).
    pub(crate) fn type_var_at(&mut self, span: Span, role: Role, name: &str) -> Arc<TypeVar> {
        let id = DeclId::At(span, role);
        if let Some(Declared::Var(var)) = self.declared_at.get(&id) {
            return var.clone();
        }
        let var = Arc::new(TypeVar::new(id.clone(), name.into()));
        self.declared_at.insert(id, Declared::Var(var.clone()));
        var
    }
}

/// The types a block or a unit declares, whose names are declared and
/// whose meanings are not worked out yet: see
/// [`Checker::declare_type_names`].
pub(crate) struct PendingTypes {
    /// Each type, with its declaration and the file it is in.
    declared: Vec<(Arc<TypeDef>, TypeDecl, gcsl2_diagnostics::FileId)>,
    /// Where each name was declared, with the file it is private to, if it
    /// is.
    seen: HashMap<(Option<gcsl2_diagnostics::FileId>, Arc<str>), Span>,
    /// The members of enums, declared once their enums can be found.
    members: Vec<(TypeDecl, gcsl2_diagnostics::FileId)>,
    /// The traits written inline as enums' bounds, by their enums.
    inline_traits: HashMap<DeclId, Arc<TypeDef>>,
}

/// The built-in types, by name.
const BUILTINS: [&str; 12] = [
    "Int", "Float", "Bool", "String", "None", "Any", "Never", "List", "Type", "Range", "Thunk",
    "Callable",
];

impl Checker<'_> {
    /// Declares the built-in types, in the scope that is open, which is the
    /// one around the file's. They are written nowhere: each is given a
    /// place of no length at the start of the prelude's file, `prelude`,
    /// so that what a program declares is the same whichever file a request
    /// starts in, and a diagnostic shows no place for one (see
    /// [`Checker::place_of`]).
    pub(crate) fn declare_prelude(&mut self, prelude: gcsl2_diagnostics::FileId) {
        for name in BUILTINS {
            let binding = match name {
                "Int" => TypeBinding::Plain(Ty::Int),
                "Float" => TypeBinding::Plain(Ty::Float),
                "Bool" => TypeBinding::Plain(Ty::Bool),
                "String" => TypeBinding::Plain(Ty::String),
                "None" => TypeBinding::Plain(Ty::None),
                "Any" => TypeBinding::Plain(Ty::Any),
                "Never" => TypeBinding::Plain(Ty::Never),
                "Range" => TypeBinding::Plain(Ty::Range),
                "Callable" => TypeBinding::Plain(Ty::Callable),
                "List" => TypeBinding::List,
                "Thunk" => TypeBinding::Thunk,
                _ => TypeBinding::Type,
            };
            let span = Span::new(prelude, gcsl2_diagnostics::TextRange::default());
            self.declare_type_binding(name.into(), span, binding);
        }
    }

    /// Where binding `id` is declared, to show: `None` for a built-in
    /// type, which is written nowhere. Every other binding's name has a
    /// length.
    pub(crate) fn place_of(&self, id: crate::block::BindingId) -> Option<Span> {
        let span = self.scopes.bindings[id.0].name_span;
        (!span.range.is_empty()).then_some(span)
    }

    /// Declares `name`, at `span`, as naming a type, in the current scope,
    /// without its being reported if it is never used.
    pub(crate) fn declare_type_binding(
        &mut self,
        name: Arc<str>,
        span: Span,
        binding: TypeBinding,
    ) -> BindingId {
        self.declare_type_binding_in(name, span, binding, false)
    }

    /// Declares `name` as naming a type, as
    /// [`declare_type_binding`](Self::declare_type_binding) does,
    /// privately to the current file if `private` is set and the scope is
    /// a unit's.
    pub(crate) fn declare_type_binding_in(
        &mut self,
        name: Arc<str>,
        span: Span,
        binding: TypeBinding,
        private: bool,
    ) -> BindingId {
        let id = BindingId(self.scopes.bindings.len());
        let ty = match &binding {
            TypeBinding::Plain(ty) => Ty::Exact(Arc::new(ty.clone())),
            TypeBinding::Decl(def) if def.params.is_empty() => Ty::Exact(Arc::new(Ty::Named(
                Arc::new(NamedTy::new(def.clone(), Vec::new())),
            ))),
            TypeBinding::List
            | TypeBinding::Type
            | TypeBinding::Thunk
            | TypeBinding::Decl(_)
            | TypeBinding::StaticParameter => Ty::Error,
        };
        let current = self.version(None, ty.clone(), span);
        self.scopes.bindings.push(BindingInfo {
            name: name.clone(),
            name_span: span,
            local: true,
            mut_range: None,
            written: None,
            declared: ty,
            current,
            read: false,
            assigned: false,
            def: None,
            call_only: None,
            ty_binding: Some(binding),
            attached: None,
        });
        self.note_binding(id, false);
        self.declare_name(name, id, private);
        id
    }

    /// Records that `def` is declared in the unit whose top level is being
    /// declared, if it is: an `impl` written there is found everywhere.
    fn note_type_unit(&mut self, def: &Arc<TypeDef>) {
        if let Some(unit) = self.unit_at(self.scopes.scopes.len() - 1) {
            self.type_units.insert(def.id().clone(), unit);
        }
    }

    /// Records that `def`, declared by `decl`, is sealed, if it is written
    /// so: only the directory it is declared in, or the file, if it is in
    /// none, can make one with `Type{ … }`. Only a distinct type or an
    /// enum's member, which `distinct` says it is, can be.
    fn note_sealed(&mut self, decl: &TypeDecl, def: &Arc<TypeDef>, distinct: bool) {
        let Some(word) = decl.word("sealed") else {
            return;
        };
        if !distinct {
            let span = Span::new(self.file, word.text_range());
            let removed = match word.next_token() {
                Some(space) if space.kind() == gcsl2_syntax::SyntaxKind::Whitespace => {
                    Span::new(self.file, word.text_range().cover(space.text_range()))
                }
                _ => span,
            };
            self.report(
                Diagnostic::error("only a distinct type or an enum's member can be sealed", span)
                    .with_note("`sealed` limits who can make a value of a type, and any value of an alias's type is one already")
                    .with_suggestion("remove `sealed`", removed, ""),
            );
            return;
        }
        // Where it can be made: its unit, or, inside a block that is not a
        // unit's top level, the unit around it.
        let unit = self.unit_stack.last().copied();
        self.sealed.insert(def.id().clone(), unit);
    }

    /// Declares the type declarations among a block's `statements`, so that
    /// they can be used anywhere in it, then works out what each means.
    pub(crate) fn declare_types(&mut self, statements: &[Stmt]) {
        let start = self.pending_escaping.len();
        let pending = self.declare_type_names(statements, None);
        self.declare_type_meanings(pending);
        self.check_pending_escaping(start);
    }

    /// Declares the names of the types among `statements`, each in the
    /// file `files` pairs with it, if they are a unit's, so that their
    /// meanings can be worked out, with
    /// [`declare_type_meanings`](Self::declare_type_meanings), once every
    /// name the unit can see is declared.
    pub(crate) fn declare_type_names(
        &mut self,
        statements: &[Stmt],
        files: Option<&[gcsl2_diagnostics::FileId]>,
    ) -> PendingTypes {
        let mut declared: Vec<(Arc<TypeDef>, TypeDecl, gcsl2_diagnostics::FileId)> = Vec::new();
        let mut seen: HashMap<(Option<gcsl2_diagnostics::FileId>, Arc<str>), Span> = HashMap::new();
        // The same, in the order declared, to search in an order that
        // does not depend on how files are numbered.
        let mut seen_in_order: Vec<(bool, Arc<str>, Span)> = Vec::new();
        let mut members: Vec<(TypeDecl, gcsl2_diagnostics::FileId)> = Vec::new();
        // The traits written inline as enums' bounds, by their enums.
        let mut inline_traits: HashMap<DeclId, Arc<TypeDef>> = HashMap::new();
        for (index, statement) in statements.iter().enumerate() {
            let Stmt::TypeDecl(decl) = statement else {
                continue;
            };
            if let Some(files) = files {
                self.switch_file(files[index]);
            }
            let names = decl.names();
            let [name_node] = &names[..] else {
                // A member, declared once its enum can be found.
                members.push((decl.clone(), self.file));
                continue;
            };
            let Some(name) = name_node.text() else {
                continue;
            };
            // A part of a dotted declaration is declared by its whole
            // dotted name, which no name can be: see `crate::dotted`.
            let name: Arc<str> = match crate::dotted::dotted_names(statement) {
                Some(dotted) => dotted
                    .names
                    .iter()
                    .map(|name| &**name)
                    .collect::<Vec<_>>()
                    .join(".")
                    .into(),
                None => name.into(),
            };
            let span = self.span(name_node.syntax());
            let trait_members = decl.trait_members();
            // A type the runtime provides, which every declaration of it
            // names: see `docs/design/bytes.md`.
            let mut builtin = None;
            let kind = if decl.extern_token().is_some() {
                self.check_extern_placed(decl.syntax(), "an `extern type`");
                let provider = decl.extern_provider();
                if self.extern_provider(provider) == crate::operation::Provider::Builtin {
                    builtin = gcsl2_runtime::BuiltinType::named(&name);
                    if builtin.is_none() {
                        self.report(Diagnostic::error(
                            format!("there is no runtime type `{name}`"),
                            span,
                        ));
                    }
                }
                DefKind::Extern
            } else if decl.word("enum").is_some() {
                DefKind::Enum {
                    implicit: decl.word("implicit").is_some(),
                }
            } else if trait_members.is_some() {
                DefKind::Trait
            } else if decl.word("distinct").is_some() {
                DefKind::Distinct
            } else {
                DefKind::Alias
            };
            // Private types of one name in different files of a unit are
            // different types.
            let private = decl.let_token().is_some();
            let key = (
                (private && files.is_some()).then_some(self.file),
                name.clone(),
            );
            let first = seen.get(&key).copied().or_else(|| {
                files?;
                seen_in_order
                    .iter()
                    .find(|(was_private, other, first)| {
                        *other == name && *was_private != key.0.is_some() && first.file != span.file
                    })
                    .map(|(_, _, first)| *first)
            });
            if let Some(first) = first {
                let diagnostic = self.declared_twice("the type", &name, span, first);
                self.report(diagnostic);
                continue;
            }
            seen_in_order.push((key.0.is_some(), name.clone(), span));
            seen.insert(key, span);
            // `Property<P>` is the one `extern type` with a type parameter:
            // what reading the property gives.
            let property = builtin == Some(gcsl2_runtime::BuiltinType::Property);
            let unparameterized = match kind {
                DefKind::Enum { .. } => Some("an enum"),
                DefKind::Extern if !property => Some("an `extern type`"),
                _ => None,
            };
            if let (Some(what), Some(params)) = (unparameterized, decl.type_params()) {
                self.report(Diagnostic::error(
                    format!("{what} cannot take type parameters yet"),
                    self.span(params.syntax()),
                ));
            }
            if builtin == Some(gcsl2_runtime::BuiltinType::Bytes) {
                self.declare_type_binding_in(name, span, TypeBinding::Plain(Ty::Bytes), private);
                continue;
            }
            let params = if unparameterized.is_some() {
                Vec::new()
            } else {
                self.type_vars(decl.type_params().as_ref())
            };
            let is_enum = matches!(kind, DefKind::Enum { .. });
            let distinct = matches!(kind, DefKind::Distinct);
            let (def, _) = self.type_def_at(span, Role::Type, |id| {
                TypeDef::new(id, name.clone(), params, kind)
            });
            self.note_type_unit(&def);
            self.note_sealed(decl, &def, distinct);
            if let Some(list) = &trait_members {
                if is_enum {
                    // A trait written as an enum's bound, which the enum's
                    // name stands for in an `impl`.
                    let (bound, _) = self.type_def_at(span, Role::InlineTrait, |id| {
                        TypeDef::new(id, name.clone(), Vec::new(), DefKind::Trait)
                    });
                    self.note_type_unit(&bound);
                    self.declare_trait(&bound, list, span);
                    inline_traits.insert(def.id().clone(), bound);
                } else {
                    self.declare_trait(&def, list, span);
                }
            }
            self.declare_type_binding_in(name, span, TypeBinding::Decl(def.clone()), private);
            declared.push((def, decl.clone(), self.file));
        }
        PendingTypes {
            declared,
            seen,
            members,
            inline_traits,
        }
    }

    /// Declares the members of enums among the types `pending` holds, and
    /// works out what each type means.
    pub(crate) fn declare_type_meanings(&mut self, pending: PendingTypes) {
        let PendingTypes {
            mut declared,
            mut seen,
            members,
            inline_traits,
        } = pending;
        // Members, by their enum's name and their own.
        for (decl, file) in members {
            self.switch_file(file);
            let names = decl.names();
            let span = self.span(names[1].syntax());
            if names.len() > 2 {
                self.report(Diagnostic::error(
                    "a member's name is its enum's name and its own, as in `Toolchain::C`",
                    self.span(names[2].syntax()),
                ));
                continue;
            }
            let (Some(family_name), Some(member)) = (names[0].text(), names[1].text()) else {
                continue;
            };
            let family_span = self.span(names[0].syntax());
            let Some(family) = self.enum_named(&family_name, family_span) else {
                continue;
            };
            // `Shape` in `type Shape::Square` names the enum, as it does
            // where the member is read.
            if self.recorder.is_some()
                && let Some(id) = self.scopes.lookup(&family_name).map(|(id, _)| id)
            {
                self.note_occurrence(family_span, id, crate::facts::Access::Read);
            }
            if let Some(params) = decl.type_params() {
                self.report(Diagnostic::error(
                    "a member cannot take type parameters",
                    self.span(params.syntax()),
                ));
            }
            if let Some(word) = decl.word("enum").or_else(|| decl.word("distinct")) {
                self.report(
                    Diagnostic::error(
                        format!(
                            "a member is always distinct, so it is not written `{}`",
                            word.text()
                        ),
                        Span::new(self.file, word.text_range()),
                    )
                    .with_note("a member is a type of its own, whose values carry its mark"),
                );
            }
            let name: Arc<str> = format!("{family_name}::{member}").into();
            if let Some(first) = seen.get(&(None, name.clone())) {
                let diagnostic = if first.file == span.file {
                    Diagnostic::error(
                        format!("the member `{}` is declared twice", shown_name(&name)),
                        span,
                    )
                    .with_label(*first, "first declared here")
                } else {
                    self.declared_twice("the member", &shown_name(&name), span, *first)
                };
                self.report(diagnostic);
                continue;
            }
            seen.insert((None, name.clone()), span);
            let (def, _) = self.type_def_at(span, Role::Type, |id| {
                TypeDef::new(
                    id,
                    name.clone(),
                    Vec::new(),
                    DefKind::Member {
                        family,
                        implicit: false,
                    },
                )
            });
            self.note_type_unit(&def);
            self.note_sealed(&decl, &def, true);
            self.declare_type_binding(name, span, TypeBinding::Decl(def.clone()));
            declared.push((def, decl.clone(), self.file));
        }

        // What each means, now that every name is declared.
        let mut traits_declared = Vec::new();
        for (def, decl, file) in &declared {
            self.switch_file(*file);
            if def.is_trait() {
                // A trait means the union of its `impl`s' types, which is
                // known once they are.
                self.resolve_trait(def, decl.type_params().as_ref());
                traits_declared.push(def.clone());
                continue;
            }
            self.scopes.push();
            if self.recorder.is_some() {
                let span = self.span(decl.syntax());
                self.note_scope(span, false);
            }
            self.declare_type_params(&def.params, decl.type_params().as_ref());
            let target = match decl.ty() {
                // A host's value has no payload, and is a value of no other
                // type but `Any`; a meaning written for one has been
                // reported.
                _ if matches!(def.kind, DefKind::Extern) => Ty::Any,
                Some(ty) => self.type_expr(&ty, true).unwrap_or(Ty::Error),
                // An enum's bound can be left out.
                None if matches!(def.kind, DefKind::Enum { .. }) => Ty::Any,
                None => Ty::Error,
            };
            self.scopes.scopes.pop();
            // An enum bounded by a trait: its members need not fit the
            // trait's types, but must implement it.
            let span = decl
                .names()
                .first()
                .map_or_else(|| self.span(decl.syntax()), |name| self.span(name.syntax()));
            let bound_trait = match (inline_traits.get(def.id()), &target) {
                (Some(bound), _) => {
                    self.resolve_trait(bound, None);
                    traits_declared.push(bound.clone());
                    Some(Arc::new(NamedTy::new(bound.clone(), Vec::new())))
                }
                (None, Ty::Named(named)) if named.def.is_trait() => Some(named.clone()),
                _ => None,
            };
            if let (Some(bound), DefKind::Enum { .. }) = (bound_trait, &def.kind) {
                def.set_target(Ty::Any);
                // Its members' methods come from `impl`s, which are all
                // known before any code is checked, so it is declared where
                // they are written.
                if self.scopes.scopes.len() - 1 == self.file_scope && !self.traits_ready {
                    self.bound_enum_by_trait(def, bound, span);
                } else {
                    self.report(
                        Diagnostic::error(
                            "an enum bounded by a trait can only be declared at the top level of a file",
                            span,
                        )
                        .with_note(
                            "its members' methods come from `impl`s, which are written at the top level of a file, and known before any code is checked",
                        ),
                    );
                }
                continue;
            }
            def.set_target(target);
        }
        // A trait declared once every `impl` is known, in a block inside a
        // file, has none: no `impl` can see it.
        if self.traits_ready {
            for def in traits_declared {
                def.set_target(Ty::Never);
            }
        }
        // A generic type that refers to itself does so with the same
        // arguments, before anything unfolds it.
        for (def, decl, file) in &declared {
            self.switch_file(*file);
            let Some(growing) = growing_reference(def) else {
                continue;
            };
            let span = decl
                .names()
                .first()
                .map_or_else(|| self.span(decl.syntax()), |name| self.span(name.syntax()));
            let how = match &growing {
                Ty::Named(named) if named.def.id() == def.id() => "as",
                _ => "through",
            };
            self.report(
                Diagnostic::error(
                    format!(
                        "{} refers to itself {how} `{growing}`, but a type that refers to itself must use the same arguments",
                        quoted(&def.name)
                    ),
                    span,
                )
                .with_note(
                    "each step into it would be a new type, with other arguments, without end",
                ),
            );
            def.set_target(Ty::Error);
        }
        // A member must fit its enum's bound.
        for (def, decl, file) in &declared {
            self.switch_file(*file);
            let Some(family) = def.family() else {
                continue;
            };
            let (payload, bound) = (def.target(), family.target());
            if !payload.fits(&bound) {
                let at = decl
                    .ty()
                    .map_or_else(|| self.span(decl.syntax()), |ty| self.span(ty.syntax()));
                self.report(
                    Diagnostic::error(
                        format!(
                            "a member of `{}` must fit inside `{bound}`, but this is `{payload}`",
                            shown_name(&family.name)
                        ),
                        at,
                    )
                    .with_note("the type after `enum` is the bound every member must fit"),
                );
                def.set_target(Ty::Error);
            }
        }
        for (def, decl, file) in &declared {
            self.switch_file(*file);
            if unguarded(def) {
                let span = decl
                    .names()
                    .first()
                    .map_or_else(|| self.span(decl.syntax()), |name| self.span(name.syntax()));
                self.report(
                    Diagnostic::error(
                        format!("{} is defined as itself", quoted(&def.name)),
                        span,
                    )
                    .with_note(
                        "a type can refer to itself only inside a structure, such as a field, a list's items or a callable's parameters",
                    ),
                );
                def.set_target(Ty::Error);
            }
        }
        for (def, _, _) in &declared {
            def.check_recursion();
        }
        // An alias in a parameter's bound can have been declared later
        // in this block. Its meaning is now available and validated.
        for (def, _, file) in &declared {
            for var in &def.params {
                if let DeclId::At(span, _) = var.id()
                    && circular_bound(var, &var.bound())
                {
                    self.switch_file(*file);
                    self.reject_circular_bound(var, *span);
                }
            }
        }
        // A member of an enum bounded by a trait must implement it.
        for (def, decl, file) in &declared {
            self.switch_file(*file);
            if def.family().is_some() {
                let span = decl
                    .names()
                    .get(1)
                    .map_or_else(|| self.span(decl.syntax()), |name| self.span(name.syntax()));
                self.check_member_implements(def, span);
            }
        }
    }

    /// `type X = …` where it is declared, which was declared where its
    /// block began: in an object block, unless it is declared with `let`,
    /// the type is a field of the object, as a definition is. A generic
    /// type is not a value, and an enum's member is not a field.
    pub(crate) fn type_decl_statement(&mut self, decl: &TypeDecl) {
        if !self.scopes.current().object || decl.let_token().is_some() {
            return;
        }
        let names = decl.names();
        let [name_node] = &names[..] else {
            return;
        };
        let Some(name) = name_node.text() else {
            return;
        };
        let Some(&id) = self.scopes.current().names.get(name.as_str()) else {
            return;
        };
        let Some(TypeBinding::Decl(def)) = self.scopes.bindings[id.0].ty_binding.clone() else {
            return;
        };
        if !def.params.is_empty() {
            return;
        }
        let span = self.span(name_node.syntax());
        let ty = Ty::Named(Arc::new(NamedTy::new(def, Vec::new())));
        let typed = self.type_value(&ty, span);
        let slot = typed.node.map(|node| self.slot(node));
        let version = self.version(slot, typed.ty, span);
        self.scopes.bindings[id.0].current = version;
        self.add_field(name.into(), id, span);
    }

    /// A type parameter for each that `list` declares.
    pub(crate) fn type_vars(&mut self, list: Option<&TypeParamList>) -> Vec<Arc<TypeVar>> {
        let Some(list) = list else {
            return Vec::new();
        };
        let mut vars: Vec<Arc<TypeVar>> = Vec::new();
        for param in list.params() {
            let Some(name) = param.name().and_then(|name| name.text()) else {
                continue;
            };
            let name: Arc<str> = name.into();
            if vars.iter().any(|var| var.name == name) {
                let span = param.name().map_or_else(
                    || self.span(param.syntax()),
                    |name| self.span(name.syntax()),
                );
                self.report(Diagnostic::error(
                    format!("the type parameter {} is declared twice", quoted(&name)),
                    span,
                ));
                continue;
            }
            let span = self.span(param.syntax());
            vars.push(self.type_var_at(span, Role::Param, &name));
        }
        vars
    }

    /// Declares `vars`, the type parameters `list` declares, in the current
    /// scope, and works out their bounds.
    pub(crate) fn declare_type_params(
        &mut self,
        vars: &[Arc<TypeVar>],
        list: Option<&TypeParamList>,
    ) {
        let Some(list) = list else {
            return;
        };
        let mut declared = Vec::new();
        for param in list.params() {
            let Some(name_node) = param.name() else {
                continue;
            };
            let Some(name) = name_node.text() else {
                continue;
            };
            let Some(var) = vars.iter().find(|var| *var.name == *name) else {
                continue;
            };
            if declared.contains(var.id()) {
                continue;
            }
            declared.push(var.id().clone());
            let span = self.span(name_node.syntax());
            self.declare_type_binding(name.into(), span, TypeBinding::Plain(Ty::Var(var.clone())));
        }
        // Bounds, once every parameter is declared, since one can use
        // another.
        for param in list.params() {
            let Some(name) = param.name().and_then(|name| name.text()) else {
                continue;
            };
            let Some(var) = vars.iter().find(|var| *var.name == *name) else {
                continue;
            };
            if let Some(bound) = param.bound() {
                let ty = self.type_expr(&bound, true).unwrap_or(Ty::Error);
                if circular_bound(var, &ty) {
                    self.reject_circular_bound(var, self.span(bound.syntax()));
                } else {
                    var.set_bound(ty);
                }
            }
        }
    }

    fn reject_circular_bound(&mut self, var: &TypeVar, span: Span) {
        var.reject_bound();
        self.report(
            Diagnostic::error(
                format!("the bound of {} refers back to itself", quoted(&var.name)),
                span,
            )
            .with_note(
                "a bound can refer to its parameter inside a trait or a structure, such as a field or a list's items",
            ),
        );
    }

    /// The type `name` names; `None` if it names none, which is reported if
    /// `report` is set.
    pub(crate) fn type_name(&mut self, name: &NameRef, report: bool) -> Option<Ty> {
        let text = name.text()?;
        let span = self.span(name.syntax());
        let (named, id) = self.resolve_type_name(&text, span, report)?;
        self.record_type_read(named, id, span);
        self.binding_type(id, &text, span, report)
    }

    /// The binding as written and the declaration it names. A generic
    /// expression must distinguish a type from a function at the declaration,
    /// before recording a read or deciding how to check its arguments.
    pub(crate) fn resolve_type_name(
        &mut self,
        text: &str,
        span: Span,
        report: bool,
    ) -> Option<(BindingId, BindingId)> {
        let found = self.scopes.lookup(text);
        let Some((named, _)) = self.host_prelude_lookup(text, found, false) else {
            if report {
                self.unknown_type(text, span);
            }
            return None;
        };
        let id = self.imported_type_binding(named, text, span, report)?;
        Some((named, id))
    }

    fn record_type_read(&mut self, named: BindingId, id: BindingId, span: Span) {
        if self.recorder.is_some() {
            self.note_occurrence(span, id, crate::facts::Access::Read);
            if named != id {
                self.note_imported_use(span, named);
            }
        }
    }

    /// The binding an import binding `id`, named `name` and used as a type
    /// at `span`, refers to, or `id` if an import did not make it; `None`
    /// if it refers to no type, which is reported if `report` is set.
    fn imported_type_binding(
        &mut self,
        id: BindingId,
        name: &str,
        span: Span,
        report: bool,
    ) -> Option<BindingId> {
        let Some(imported) = self.imported.get(&id).cloned() else {
            return Some(id);
        };
        self.scopes.bindings[id.0].read = true;
        match imported {
            crate::module::Imported::Name(unit, imported_name) => {
                // Types are declared before any code is checked.
                match self.unit_binding(unit, &imported_name, false) {
                    Some(target) if !self.imported.contains_key(&target) => Some(target),
                    _ => {
                        if report {
                            self.report(Diagnostic::error(
                                format!("{} is not a type", quoted(name)),
                                span,
                            ));
                        }
                        None
                    }
                }
            }
            crate::module::Imported::Unit(_) => {
                if report {
                    self.report(
                        Diagnostic::error(
                            format!("{} is a directory, not a type", quoted(name)),
                            span,
                        )
                        .with_help(format!(
                            "to name a type it declares, write `{}.Name`",
                            name::display(name)
                        )),
                    );
                }
                None
            }
            crate::module::Imported::Nothing(path) => {
                if report {
                    self.missing_import(path);
                }
                None
            }
        }
    }

    /// Reports `Thunk`, at `span`, written without the type of its result.
    pub(crate) fn thunk_needs_result(&mut self, span: Span) {
        self.report(
            Diagnostic::error("`Thunk` needs the type of its result", span).with_suggestion(
                "for a thunk that gives anything, write `Thunk<Any>`",
                span,
                "Thunk<Any>",
            ),
        );
    }

    /// The type binding `id`, named `name` and written at `span`, names;
    /// `None` if it names none, which is reported if `report` is set.
    fn binding_type(&mut self, id: BindingId, text: &str, span: Span, report: bool) -> Option<Ty> {
        self.scopes.bindings[id.0].read = true;
        self.note_mention(id, span);
        match self.scopes.bindings[id.0].ty_binding.clone() {
            Some(TypeBinding::Plain(ty)) => Some(ty),
            Some(TypeBinding::StaticParameter) => {
                if report {
                    self.static_parameter_used(text, span);
                }
                None
            }
            Some(TypeBinding::List) => {
                if report {
                    self.report(
                        Diagnostic::error("`List` needs the type of its items", span)
                            .with_suggestion(
                                "for a list of anything, write `List<Any>`",
                                span,
                                "List<Any>",
                            ),
                    );
                }
                None
            }
            Some(TypeBinding::Thunk) => {
                if report {
                    self.thunk_needs_result(span);
                }
                None
            }
            Some(TypeBinding::Type) => Some(Ty::Type(Arc::new(Ty::Any))),
            Some(TypeBinding::Decl(def)) if def.params.is_empty() => {
                if !self.ready_for_operand(&def) {
                    return None;
                }
                if matches!(def.kind, DefKind::Extern) {
                    self.note_extern_use(crate::ExternKind::Type, id, span);
                }
                Some(Ty::Named(Arc::new(NamedTy::new(def, Vec::new()))))
            }
            Some(TypeBinding::Decl(def)) => {
                if report {
                    let count = def.params.len();
                    let names: Vec<&str> = def.params.iter().map(|param| &*param.name).collect();
                    self.report(
                        Diagnostic::error(
                            format!(
                                "{} needs {}",
                                quoted(&def.name),
                                if count == 1 {
                                    "a type".to_owned()
                                } else {
                                    format!("{count} types")
                                }
                            ),
                            span,
                        )
                        .with_help(format!(
                            "give it its types after its name, as in `{}<{}>`",
                            name::display(&def.name),
                            names.join(", ")
                        )),
                    );
                }
                None
            }
            None => {
                // A binding whose value is a type known before the program
                // runs names that type.
                let ty = self.narrowed(id);
                if let Ty::Exact(inner) = ty {
                    // Its value is not needed while the program runs, but it
                    // is used.
                    let binding = &mut self.scopes.bindings[id.0];
                    binding.read = true;
                    binding.current.read = true;
                    return Some((*inner).clone());
                }
                if report && ty != Ty::Error {
                    self.report(
                        Diagnostic::error(format!("{} is not a type", quoted(text)), span)
                            .with_label(
                                self.scopes.bindings[id.0].name_span,
                                format!("{} is declared here", quoted(text)),
                            )
                            .with_note(format!("it is {}", ty.with_article())),
                    );
                }
                None
            }
        }
    }

    /// A declaration's `typeof` can reach a callable before this block's
    /// recursive types have been validated. Mark cycles that are already
    /// known so its conversions stop at recursive references. Leave invalid
    /// types for the normal declaration diagnostics, without unfolding them.
    fn ready_for_operand(&self, def: &Arc<TypeDef>) -> bool {
        if self.traits_ready || !self.trials.active() || def.recursion_checked() {
            return true;
        }
        let mut seen = HashSet::new();
        let mut pending = vec![def.clone()];
        let mut references = References::default();
        while let Some(def) = pending.pop() {
            if def.recursion_checked() || !seen.insert(def.id().clone()) {
                continue;
            }
            if references.recursive(&def) {
                if growing_reference(&def).is_some() || unguarded(&def) {
                    return false;
                }
                def.set_recursive();
            }
            each_named(&def.target(), &mut |named| {
                pending.push(named.def.clone());
                false
            });
        }
        true
    }

    /// Resolves `util.Pair` and `util.Toolchain::C` to the binding, its
    /// written name and its span. Type arguments, if present, are applied
    /// after lookup so both forms follow the same imports and visibility.
    fn qualified_type_binding(
        &mut self,
        path: &Path,
        prefix: &[NameRef],
        report: bool,
    ) -> Option<(BindingId, String, Span)> {
        // A type a dotted declaration declares, as `dev.peios.Version`.
        let dotted: Option<Vec<String>> = prefix
            .iter()
            .chain(&path.segments())
            .map(NameRef::text)
            .collect();
        if let Some(dotted) = dotted {
            let full = dotted.join(".");
            if let Some((id, _)) = self.scopes.lookup(&full)
                && self.scopes.bindings[id.0].ty_binding.is_some()
            {
                let span = self.span(path.syntax());
                if self.recorder.is_some()
                    && let Some(last) = path.segments().last()
                {
                    let last = self.span(last.syntax());
                    self.note_dotted_type(prefix, last, id);
                }
                return Some((id, full, span));
            }
        }
        let mut unit = None;
        for segment in prefix {
            let text = segment.text()?;
            let span = self.span(segment.syntax());
            // Types are declared before any code is checked, so nothing is
            // checked to find one.
            let id = match unit {
                None => self.scopes.lookup(&text).map(|(id, _)| id),
                Some(unit) => self.unit_binding(unit, &text, false),
            };
            if let Some(id) = id {
                self.note_occurrence(span, id, crate::facts::Access::Read);
            }
            match id.and_then(|id| {
                self.scopes.bindings[id.0].read = true;
                self.imported.get(&id).cloned()
            }) {
                Some(crate::module::Imported::Unit(next)) => unit = Some(next),
                Some(crate::module::Imported::Nothing(path)) => {
                    if report {
                        self.missing_import(path);
                    }
                    return None;
                }
                _ => {
                    if report {
                        self.report(
                            Diagnostic::error(
                                format!("{} is not an imported directory", quoted(&text)),
                                span,
                            )
                            .with_note("in a type, a name before a dot names a directory an `import` binds, as `util` in `util.Version`"),
                        );
                    }
                    return None;
                }
            }
        }
        let unit = unit?;
        let segments = path.segments();
        let names: Vec<String> = segments.iter().filter_map(NameRef::text).collect();
        let last = segments.last()?;
        let span = self.span(last.syntax());
        let full = names.join("::");
        match self.unit_binding(unit, &full, false) {
            Some(id) if !self.imported.contains_key(&id) => {
                if self.recorder.is_some()
                    && let [family, _] = segments.as_slice()
                {
                    self.note_qualified_family(self.span(family.syntax()), id);
                }
                self.note_occurrence(span, id, crate::facts::Access::Read);
                Some((id, full, span))
            }
            _ => {
                if report {
                    self.report(Diagnostic::error(
                        format!(
                            "`{}` declares no type `{}`",
                            self.modules.unit(unit).name,
                            shown_name(&full)
                        ),
                        span,
                    ));
                }
                None
            }
        }
    }

    /// A qualified type given types, as in `util.Pair<Int>`.
    pub(crate) fn applied_path_type(
        &mut self,
        path: &Path,
        args: &[TypeExpr],
        span: Span,
        report: bool,
    ) -> Option<Ty> {
        let prefix = path.prefix();
        if prefix.is_empty() || path.segments().len() != 1 {
            if report {
                self.not_built(path.syntax(), "enum members");
            }
            return None;
        }
        let binding = self.qualified_type_binding(path, &prefix, report)?;
        self.apply_type_binding(binding, args, span, report)
    }

    /// `name<args>`, a type given types, where the types are `args` and
    /// the whole is at `span`.
    pub(crate) fn applied_type(
        &mut self,
        name: &NameRef,
        args: &[TypeExpr],
        span: Span,
        report: bool,
    ) -> Option<Ty> {
        let text = name.text()?;
        let name_span = self.span(name.syntax());
        let (named, id) = self.resolve_type_name(&text, name_span, report)?;
        self.record_type_read(named, id, name_span);
        self.apply_type_binding((id, text, name_span), args, span, report)
    }

    fn apply_type_binding(
        &mut self,
        (id, text, name_span): (BindingId, String, Span),
        args: &[TypeExpr],
        span: Span,
        report: bool,
    ) -> Option<Ty> {
        self.scopes.bindings[id.0].read = true;
        self.note_mention(id, name_span);
        let binding = self.scopes.bindings[id.0].ty_binding.clone();
        let wanted = match &binding {
            Some(TypeBinding::List | TypeBinding::Type | TypeBinding::Thunk) => 1,
            Some(TypeBinding::Decl(def)) if !def.params.is_empty() => def.params.len(),
            Some(TypeBinding::StaticParameter) => {
                if report {
                    self.static_parameter_used(&text, name_span);
                }
                return None;
            }
            _ => {
                if report {
                    let message = if binding.is_some() {
                        format!("{} takes no types", quoted(&text))
                    } else {
                        format!("{} is not a type that takes types", quoted(&text))
                    };
                    self.report(Diagnostic::error(message, name_span));
                }
                return None;
            }
        };
        if args.len() != wanted {
            if report {
                let mut diagnostic = Diagnostic::error(
                    format!(
                        "{} takes {}, not {}",
                        quoted(&text),
                        if wanted == 1 {
                            "one type".to_owned()
                        } else {
                            format!("{wanted} types")
                        },
                        args.len()
                    ),
                    span,
                );
                if text == "List" {
                    diagnostic = diagnostic.with_help(
                        "for a list of several types, use a union: `List<Int | String>`",
                    );
                }
                self.report(diagnostic);
            }
            return None;
        }
        let checked: Vec<Option<Ty>> = args.iter().map(|arg| self.type_expr(arg, report)).collect();
        let checked: Vec<Ty> = checked.into_iter().collect::<Option<_>>()?;
        match binding {
            Some(TypeBinding::List) => Some(Ty::List(Arc::new(checked[0].clone()))),
            Some(TypeBinding::Type) => Some(Ty::Type(Arc::new(checked[0].clone()))),
            Some(TypeBinding::Thunk) => {
                Some(Ty::Function(Arc::new(FnTy::thunk(checked[0].clone()))))
            }
            Some(TypeBinding::Decl(def)) => {
                if !self.ready_for_operand(&def) {
                    return None;
                }
                let map: HashMap<DeclId, Ty> = def
                    .params
                    .iter()
                    .zip(&checked)
                    .map(|(param, arg)| (param.id().clone(), arg.clone()))
                    .collect();
                let mut ok = true;
                for ((param, arg), written) in def.params.iter().zip(&checked).zip(args) {
                    let bound = param.bound().substitute(&map);
                    let at = self.span(written.syntax());
                    // A trait's meaning is known once every `impl` is: a
                    // bound that holds one is checked then.
                    if !self.traits_ready && holds_trait(&bound) {
                        if report {
                            self.pending_bounds.push(crate::PendingBound {
                                param: param.name.clone(),
                                owner: def.name.clone(),
                                arg: arg.clone(),
                                bound,
                                span: at,
                            });
                        }
                        continue;
                    }
                    if !arg.fits(&bound) {
                        if report {
                            self.report_bound(&param.name, &def.name, arg, &bound, at);
                        }
                        ok = false;
                    }
                }
                ok.then(|| Ty::Named(Arc::new(NamedTy::new(def, checked))))
            }
            _ => unreachable!("only types that take types get here"),
        }
    }

    /// Reports that `arg`, written at `span`, does not fit `bound`, the
    /// bound of the type parameter `param` of `owner`.
    pub(crate) fn report_bound(
        &mut self,
        param: &str,
        owner: &str,
        arg: &Ty,
        bound: &Ty,
        span: Span,
    ) {
        self.report(
            Diagnostic::error(
                format!(
                    "{} must fit inside `{bound}`, but this is `{arg}`",
                    quoted(param)
                ),
                span,
            )
            .with_note(format!("it is a type parameter of {}", quoted(owner))),
        );
    }

    /// The enum `name`, written at `span`; `None`, having reported it, if it
    /// names none.
    fn enum_named(&mut self, name: &str, span: Span) -> Option<Arc<TypeDef>> {
        let found = self
            .type_lookup(name)
            .map(|id| (id, self.scopes.bindings[id.0].ty_binding.clone()));
        match found {
            Some((id, Some(TypeBinding::Decl(def))))
                if matches!(def.kind, DefKind::Enum { .. }) =>
            {
                self.scopes.bindings[id.0].read = true;
                Some(def)
            }
            Some((_, Some(TypeBinding::StaticParameter))) => {
                self.static_parameter_used(name, span);
                None
            }
            Some((_, Some(_))) => {
                self.report(
                    Diagnostic::error(format!("{} is not an enum", quoted(name)), span)
                        .with_note("only an enum has members, as in `type Toolchain = enum { … }`"),
                );
                None
            }
            _ => {
                self.unknown_type(name, span);
                None
            }
        }
    }

    /// The binding `name` refers to as a type, following an import of a
    /// name to what it imports.
    pub(crate) fn type_lookup(&mut self, name: &str) -> Option<BindingId> {
        let found = self.scopes.lookup(name);
        let (id, _) = self.host_prelude_lookup(name, found, false)?;
        match self.imported.get(&id).cloned() {
            Some(crate::module::Imported::Name(unit, imported)) => {
                self.scopes.bindings[id.0].read = true;
                self.unit_binding(unit, &imported, false)
            }
            Some(_) => None,
            None => Some(id),
        }
    }

    pub(crate) fn static_parameter_used(&mut self, name: &str, span: Span) {
        let message = if name == "This" {
            "`This` here depends on the `impl`'s type parameters".to_owned()
        } else {
            format!(
                "a static value cannot use its `impl`'s type parameter {}",
                quoted(name)
            )
        };
        self.report(
            Diagnostic::error(message, span)
                .with_note("a static value belongs to the type, not to one use of it"),
        );
    }

    /// The binding of the member `full`, as in `Toolchain::C`, of enum
    /// `family`: where the code being checked sees it, in the directory
    /// the enum is declared in, or in a directory the current file
    /// imports, where a member declared outside its enum's directory is
    /// visible.
    fn member_lookup(&mut self, full: &str, family: &Arc<TypeDef>) -> Option<BindingId> {
        let is_member = |this: &Self, id: BindingId| {
            matches!(&this.scopes.bindings[id.0].ty_binding,
                Some(TypeBinding::Decl(member)) if member.family().is_some_and(|of| of.id() == family.id()))
        };
        if let Some((id, _)) = self.scopes.lookup(full)
            && is_member(self, id)
        {
            return Some(id);
        }
        let mut units: Vec<crate::module::UnitId> = self
            .type_units
            .get(family.id())
            .copied()
            .into_iter()
            .collect();
        if let Some(imports) = self.file_imports.get(&self.file) {
            let mut imports: Vec<_> = imports.iter().copied().collect();
            imports.sort();
            units.extend(imports);
        }
        units
            .into_iter()
            .filter_map(|unit| self.unit_scope(unit).names.get(full).copied())
            .find(|id| is_member(self, *id))
    }

    /// The unit that declares the member named `member` of `family` which
    /// the value a `match`, an `is` or a `catch` tests can be, if the
    /// current file does not import that unit, so that the member cannot
    /// be named in it: see [`member_lookup`](Self::member_lookup).
    fn member_declared_elsewhere(
        &self,
        family: &Arc<TypeDef>,
        member: &str,
    ) -> Option<crate::module::UnitId> {
        let tested = self.implicit_scope.as_ref()?;
        let unit = tested.members().iter().find_map(|held| match held {
            Ty::Named(named)
                if !named.def.is_implicit()
                    && named.def.family().is_some_and(|of| of.id() == family.id())
                    && named.def.member_name() == member =>
            {
                self.type_units.get(named.def.id()).copied()
            }
            _ => None,
        })?;
        let imported = self
            .file_imports
            .get(&self.file)
            .is_some_and(|imports| imports.contains(&unit));
        (!imported).then_some(unit)
    }

    /// What the current file writes after `import` to import `unit`, and
    /// whether it is quoted, if that can be said: for a directory of the
    /// file's own module its path from the module's top, and for another
    /// module's its module's name and its path inside that.
    fn import_of(&self, unit: crate::module::UnitId) -> Option<(String, bool)> {
        let top = |unit: crate::module::UnitId| self.modules.chain(unit).first().copied();
        let module = top(unit)?;
        // A directory below its module's top is named by its path from it.
        let inside = (module != unit).then(|| self.modules.unit(unit).name.as_str());
        if self.modules.unit_of(self.file).and_then(top) == Some(module) {
            // An unquoted path cannot name the top itself.
            return Some((inside?.to_owned(), false));
        }
        let name = self.modules.module_name(unit)?;
        Some(match inside {
            Some(inside) => (format!("{name}/{inside}"), true),
            None => (name.to_owned(), true),
        })
    }

    /// The type `path`, a member of an enum such as `Toolchain::C`, names;
    /// `None` if it names none, which is reported if `report` is set.
    pub(crate) fn path_type(&mut self, path: &Path, report: bool) -> Option<Ty> {
        let prefix = path.prefix();
        if !prefix.is_empty() {
            let (id, text, span) = self.qualified_type_binding(path, &prefix, report)?;
            return self.binding_type(id, &text, span, report);
        }
        let segments = path.segments();
        let [family, member] = &segments[..] else {
            if report && let Some(extra) = segments.get(2) {
                self.report(Diagnostic::error(
                    "a member's name is its enum's name and its own, as in `Toolchain::C`",
                    self.span(extra.syntax()),
                ));
            }
            return None;
        };
        let (Some(family_name), Some(member_name)) = (family.text(), member.text()) else {
            return None;
        };
        let family_span = self.span(family.syntax());
        let def = if report {
            self.enum_named(&family_name, family_span)?
        } else {
            let id = self.type_lookup(&family_name)?;
            match &self.scopes.bindings[id.0].ty_binding {
                Some(TypeBinding::Decl(def)) if matches!(def.kind, DefKind::Enum { .. }) => {
                    def.clone()
                }
                _ => return None,
            }
        };
        if self.recorder.is_some()
            && let Some(id) = self.scopes.lookup(&family_name).map(|(id, _)| id)
        {
            self.note_occurrence(family_span, id, crate::facts::Access::Read);
        }
        let member_span = self.span(member.syntax());
        let full = format!("{family_name}::{member_name}");
        let found = self.member_lookup(&full, &def).and_then(|id| {
            match &self.scopes.bindings[id.0].ty_binding {
                Some(TypeBinding::Decl(member)) => Some((id, member.clone())),
                _ => None,
            }
        });
        if let Some((id, member)) = found {
            self.scopes.bindings[id.0].read = true;
            self.note_occurrence(member_span, id, crate::facts::Access::Read);
            return Some(Ty::Named(Arc::new(NamedTy::new(member, Vec::new()))));
        }
        // A member of an implicit enum that is not declared is found in the
        // type of the value a `match` or `is` tests.
        if matches!(def.kind, DefKind::Enum { implicit: true })
            && let Some(scope) = &self.implicit_scope
        {
            let found: Vec<Ty> = implicit_members(&scope.members())
                .filter(|named| {
                    named.def.family().is_some_and(|of| of.id() == def.id())
                        && named.def.member_name() == member_name
                })
                .cloned()
                .map(Ty::Named)
                .collect();
            if let [Ty::Named(named)] = &found[..] {
                let member = named.def.clone();
                self.note_implicit_member(member_span, &member);
            }
            if !found.is_empty() {
                return Some(Ty::union(found));
            }
        }
        if report {
            let span = self.span(member.syntax());
            let mut diagnostic = Diagnostic::error(
                format!(
                    "`{}` has no member {}",
                    shown_name(&def.name),
                    quoted(&member_name)
                ),
                span,
            );
            // The value tested can be a member of this name that another
            // directory declares, which is named only where that directory
            // is imported.
            if let Some(unit) = self.member_declared_elsewhere(&def, &member_name) {
                let import = self.import_of(unit);
                let declared_in = match &import {
                    Some((path, _)) => path.clone(),
                    None => self.modules.unit(unit).name.clone(),
                };
                let mut diagnostic = diagnostic.with_note(format!(
                    "`{}::{member_name}` is declared in `{declared_in}`, which this file does not import",
                    shown_name(&def.name)
                ));
                if let Some((path, in_quotes)) = import {
                    let written = if in_quotes {
                        format!("\"{path}\"")
                    } else {
                        path
                    };
                    diagnostic =
                        diagnostic.with_help(format!("add `import {written}` to name it here"));
                }
                self.report(diagnostic);
                return None;
            }
            let prefix = format!("{family_name}::");
            let names: Vec<String> = self
                .scopes
                .scopes
                .iter()
                .flat_map(|scope| scope.names.keys())
                .filter_map(|name| name.strip_prefix(&prefix).map(str::to_owned))
                .collect();
            if let Some(similar) = similar(&member_name, names.iter().map(String::as_str)) {
                diagnostic = diagnostic.with_possible_suggestion(
                    format!("a member with a similar name exists: {}", quoted(similar)),
                    span,
                    name::display(similar),
                );
            }
            if matches!(def.kind, DefKind::Enum { implicit: true }) {
                diagnostic = diagnostic
                    .with_note(
                        "a member of an implicit enum that is not declared is created by making one, as in `Problem::NoPort{ … }`",
                    )
                    .with_note(
                        "it can be named only where a value's type holds it: in an arm of a `match` on the value, or after `is`",
                    );
            }
            self.report(diagnostic);
        }
        None
    }

    /// `Version{ "1.3" }`: a value of a type, made from a block. The block
    /// is checked against the type, or, for a distinct type, against its
    /// payload, and its value is then marked as the distinct type's.
    pub(crate) fn construct(&mut self, expr: &ConstructExpr) -> Typed {
        let span = self.span(expr.syntax());
        let ty = match expr.target() {
            Some(Expr::Name(name)) => self.type_name(&name, true),
            Some(Expr::Generic(generic)) => match generic.target() {
                Some(Expr::Name(name)) => {
                    let at = self.span(generic.syntax());
                    self.applied_type(&name, &generic.args(), at, true)
                }
                Some(Expr::Path(path)) => {
                    let at = self.span(generic.syntax());
                    self.applied_path_type(&path, &generic.args(), at, true)
                }
                Some(other) => {
                    self.not_built(other.syntax(), "types given to this");
                    None
                }
                None => None,
            },
            Some(Expr::Path(path)) => match self.implicit_target(&path) {
                Some(family) => {
                    // Creating a member of an implicit enum by making one.
                    let Some(block) = expr.block() else {
                        return Typed::ERROR;
                    };
                    return self.make_implicit(&path, family, &block, span);
                }
                None => self.path_type(&path, true),
            },
            _ => None,
        };
        let Some(block) = expr.block() else {
            return Typed::ERROR;
        };
        let block_span = self.span(block.syntax());
        let typed = self.expr(&Expr::Block(block.clone()));
        let Some(ty) = ty else {
            return Typed::ERROR;
        };
        self.note_expected(&Expr::Block(block.clone()), &ty);
        let shown = expr.target().map_or_else(
            || ty.to_string(),
            |target| target.syntax().text().to_string(),
        );
        if let Ty::Named(named) = &ty
            && named.def.is_trait()
        {
            self.report(
                Diagnostic::error(
                    format!("a trait is not made itself: `{shown}` is every value whose type implements it"),
                    span,
                )
                .with_note("make a value of a type that implements it"),
            );
            return Typed { node: None, ty };
        }
        // A host's type is made only by its host.
        if let Ty::Named(named) = ty.unfold()
            && matches!(named.def.kind, DefKind::Extern)
        {
            let at = expr
                .target()
                .map_or(span, |target| self.span(target.syntax()));
            self.report(
                Diagnostic::error(
                    format!("`{shown}` is an `extern type`, so only its host makes one"),
                    at,
                )
                .with_note("a value of it comes from an `extern fn` that gives one"),
            );
            return Typed { node: None, ty };
        }
        // A sealed type is made only where it is declared.
        if let Ty::Named(named) = ty.unfold()
            && let Some(home) = self.sealed.get(named.def.id()).copied()
            && home != self.unit_stack.last().copied()
        {
            let at = expr
                .target()
                .map_or(span, |target| self.span(target.syntax()));
            let name = named.def.name.clone();
            let constructor = self
                .type_units
                .get(named.def.id())
                .copied()
                .and_then(|unit| self.unit_scope(unit).names.get(&name).copied())
                .or_else(|| self.type_lookup(&name))
                .and_then(|id| self.scopes.bindings[id.0].attached)
                .is_some();
            let mut diagnostic = Diagnostic::error(
                format!(
                    "`{shown}` is sealed, so only its own directory can make one with `{shown}{{ … }}`"
                ),
                at,
            );
            diagnostic = if constructor {
                diagnostic.with_help(format!(
                    "call `{shown}(…)`, which its directory declares to make one"
                ))
            } else {
                diagnostic.with_note(
                    "its directory declares no function of its name to make one, so it cannot be made here",
                )
            };
            self.report(diagnostic);
            return Typed { node: None, ty };
        }
        let (target, mark) = match ty.unfold() {
            Ty::Named(named) if matches!(named.def.kind, DefKind::Enum { .. }) => {
                self.report(
                    Diagnostic::error(
                        format!("an enum is not made itself: one of its members is, as in `{shown}::Member{{ … }}`"),
                        span,
                    )
                    .with_note(format!("`{shown}` means any of its members")),
                );
                return Typed { node: None, ty };
            }
            Ty::Named(named) => (named.payload().clone(), Some(self.runtime_mark(named))),
            _ => (ty.clone(), None),
        };
        if typed.ty == Ty::Error {
            return Typed { node: None, ty };
        }
        if self.report_typo_in_block(&block, &typed.ty, &target, &shown)
            || self.report_misspelt_field(&Expr::Block(block.clone()), &typed.ty, &target, None)
        {
            return Typed { node: None, ty };
        }
        self.note_constructed(block_span, &typed.ty, &target);
        let Some(converted) = self.convert(typed.clone(), &target, block_span) else {
            let mut diagnostic = Diagnostic::error(
                format!(
                    "`{shown}{{ … }}` needs {}, but this block is {}",
                    target.with_article(),
                    typed.ty.with_article()
                ),
                block_span,
            );
            if mark.is_some() {
                diagnostic =
                    diagnostic.with_note(format!("`{shown}` is a distinct type of `{target}`"));
            }
            self.report(diagnostic);
            return Typed { node: None, ty };
        };
        let node = converted.node.map(|node| match mark {
            Some(mark) => self.add(NodeKind::Mark(node, Arc::new(mark)), span),
            None => node,
        });
        Typed { node, ty }
    }

    /// `(expression: Type)`: the expression, given a type it fits, as a
    /// typed binding gives it. It is never an unchecked cast: an
    /// expression that does not fit is reported.
    pub(crate) fn ascribe(&mut self, expr: &gcsl2_syntax::ast::AscribeExpr) -> Typed {
        let span = self.span(expr.syntax());
        let written = expr.ty();
        let ty = written.as_ref().and_then(|ty| self.type_expr(ty, true));
        let Some(value) = expr.expr() else {
            return Typed::ERROR;
        };
        let typed = match &ty {
            Some(ty) => self.expr_expecting(&value, ty),
            None => self.expr(&value),
        };
        let (Some(ty), Some(written)) = (ty, written) else {
            return Typed::ERROR;
        };
        let value_span = self.span(value.syntax());
        let written_span = self.span(written.syntax());
        let shown = self.written_type(&ty, written_span);
        if let Expr::Block(block) = &value
            && self.report_typo_in_block(block, &typed.ty, &ty, &shown)
        {
            return Typed { node: None, ty };
        }
        if self.report_misspelt_field(&value, &typed.ty, &ty, Some(written_span)) {
            return Typed { node: None, ty };
        }
        if typed.ty == Ty::Error {
            return Typed { node: None, ty };
        }
        match self.convert(typed.clone(), &ty, span) {
            Some(converted) => Typed {
                node: converted.node,
                ty,
            },
            None => {
                let mut diagnostic = Diagnostic::error(
                    format!(
                        "this is {}, which does not fit `{shown}`",
                        typed.ty.with_article()
                    ),
                    value_span,
                )
                .with_label(written_span, "the type it is given")
                .with_note("a type written for an expression must be one it fits");
                if let Some(note) = crate::ty::callable_note(&typed.ty, &ty) {
                    diagnostic = diagnostic.with_note(note);
                }
                self.report(self.blame(diagnostic, &[value_span]));
                Typed { node: None, ty }
            }
        }
    }

    /// The implicit enum whose member `path` names, if it names one that is
    /// not declared, which making one creates.
    fn implicit_target(&mut self, path: &Path) -> Option<Arc<TypeDef>> {
        let segments = path.segments();
        let [family, member] = &segments[..] else {
            return None;
        };
        if !path.prefix().is_empty() {
            return None;
        }
        let (family_name, member_name) = (family.text()?, member.text()?);
        let id = self.type_lookup(&family_name)?;
        let def = match &self.scopes.bindings[id.0].ty_binding {
            Some(TypeBinding::Decl(def))
                if matches!(def.kind, DefKind::Enum { implicit: true }) =>
            {
                def.clone()
            }
            _ => return None,
        };
        let full = format!("{family_name}::{member_name}");
        if self.member_lookup(&full, &def).is_some() {
            return None;
        }
        self.scopes.bindings[id.0].read = true;
        Some(def)
    }

    /// `Family::Member{ … }`, at `span`, which creates the member `path`
    /// names of `family`, an implicit enum: its type is its name and the
    /// type of the block, whose fields keep their literal types.
    fn make_implicit(
        &mut self,
        path: &Path,
        family: Arc<TypeDef>,
        block: &BlockExpr,
        span: Span,
    ) -> Typed {
        let typed = self.expr(&Expr::Block(block.clone()));
        let member = path
            .segments()
            .get(1)
            .and_then(|member| member.text())
            .unwrap_or_default();
        if typed.ty == Ty::Error {
            return Typed::ERROR;
        }
        let bound = family.target();
        if !typed.ty.fits(&bound) {
            self.report(
                Diagnostic::error(
                    format!(
                        "a member of `{}` must fit inside `{bound}`, but this is {}",
                        shown_name(&family.name),
                        typed.ty.with_article()
                    ),
                    self.span(block.syntax()),
                )
                .with_note("the type after `enum` is the bound every member must fit"),
            );
            return Typed::ERROR;
        }
        // A member made this way has no declaration to write an `impl` for,
        // so it can only take its enum's trait's defaults.
        if let Some(required) = self.required_without_default(&family) {
            self.report(
                Diagnostic::error(
                    format!(
                        "`{}::{member}` is not declared, so it cannot implement `{}`",
                        shown_name(&family.name),
                        shown_name(&family.name)
                    ),
                    span,
                )
                .with_note(format!(
                    "the trait `{}` is bounded by has no default for {}, and a member made without a declaration has no `impl`",
                    shown_name(&family.name),
                    quoted(&required)
                ))
                .with_help(format!(
                    "declare the member, as in `type {}::{member} = …`, and write an `impl` for it",
                    shown_name(&family.name)
                )),
            );
            return Typed::ERROR;
        }
        let def = self.implicit_member(&family, &member);
        // It has no declaration, so a field that hides a method of its
        // enum's trait is warned of where it is made.
        let shown = format!("{}::{member}", shown_name(&family.name));
        self.warn_fields_hiding_trait_members(&family, &shown, &typed.ty, span);
        if self.recorder.is_some() {
            let segments = path.segments();
            if let Some(family_name) = segments.first().and_then(|name| name.text())
                && let Some((id, _)) = self.scopes.lookup(&family_name)
            {
                let family_span = self.span(segments[0].syntax());
                self.note_occurrence(family_span, id, crate::facts::Access::Read);
            }
            if let Some(name) = segments.get(1) {
                let member_span = self.span(name.syntax());
                self.note_implicit_member(member_span, &def);
            }
        }
        let named = NamedTy::implicit(def, typed.ty.clone(), Some(span));
        let mark = self.runtime_mark(&named);
        let node = typed
            .node
            .map(|node| self.add(NodeKind::Mark(node, Arc::new(mark)), span));
        Typed {
            node,
            ty: Ty::Named(Arc::new(named)),
        }
    }

    /// Reports two members of an implicit enum of one name whose fields
    /// have different names, which meet in `ty`, the type of the value at
    /// `span`.
    pub(crate) fn report_implicit_conflicts(&mut self, ty: &Ty, span: Span) {
        // Repeating an alias cannot introduce a new clash. Distinct
        // declarations and different applications keep their origins.
        let alternatives = ty.test_members();
        let members: Vec<_> = implicit_members(&alternatives).collect();
        for (index, first) in members.iter().enumerate() {
            let clash = members[index + 1..].iter().find(|other| {
                crate::ty::same_member(&first.def, &other.def)
                    && !crate::ty::same_fields(first.payload(), other.payload())
            });
            let Some(other) = clash else {
                continue;
            };
            // Each clash is reported once, where it first meets.
            let pair = (first.origin, other.origin);
            if self.reported_clashes.contains(&pair) {
                return;
            }
            self.reported_clashes.push(pair);
            let name = shown_name(&first.def.name);
            let mut diagnostic = Diagnostic::error(
                format!("two members `{name}` with different fields meet here"),
                span,
            )
            .with_note(format!(
                "one is `{}`, the other `{}`",
                first.payload(),
                other.payload()
            ))
            .with_note(
                "a member of an implicit enum is its name and its fields, so two of one name must have fields of the same names where they meet",
            );
            for origin in [first.origin, other.origin].into_iter().flatten() {
                diagnostic = diagnostic.with_label(origin, format!("`{name}` is made here"));
            }
            self.report(diagnostic);
            return;
        }
    }

    /// Reports a field that `block`, whose value is of type `value`,
    /// declares and `target` lacks, which is most likely a typo: the value
    /// would lose it. `shown` names the type made. Returns whether it did.
    fn report_typo_in_block(
        &mut self,
        block: &BlockExpr,
        value: &Ty,
        target: &Ty,
        shown: &str,
    ) -> bool {
        let (Ty::Object(written), Some(expected)) = (value, target.operational().as_object())
        else {
            return false;
        };
        for (name, _) in written.fields() {
            if expected.takes(name) {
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
                .unwrap_or_else(|| self.span(block.syntax()));
            let names = expected.fields().iter().map(|(name, _)| &**name);
            let diagnostic = lost_field(name, field_span, shown, target, similar(name, names));
            self.report(diagnostic);
            return true;
        }
        false
    }

    /// Reports a field that `value`, of type `given`, writes in place
    /// where a `target` is wanted, if `target` lacks it and its name is
    /// close to that of a field of `target` the object leaves out: most
    /// likely a misspelt optional field, which the value would lose
    /// without a word. Objects and lists written inside `value` are looked
    /// through. A field lost under any other name is not reported: an
    /// object given a type with fewer fields loses the others. `written`
    /// is where `target` is written, if it is shown as written. Returns
    /// whether it reported one.
    pub(crate) fn report_misspelt_field(
        &mut self,
        value: &Expr,
        given: &Ty,
        target: &Ty,
        written: Option<Span>,
    ) -> bool {
        // The types say whether a field is lost under such a name. Only
        // then is the syntax walked to find where it is written.
        if !matches!(value, Expr::Block(_) | Expr::List(_) | Expr::Paren(_))
            || !loses_misspelt_field(given, target, 0)
        {
            return false;
        }
        self.report_misspelt_in(value, given, target, written, 0)
    }

    /// As [`report_misspelt_field`](Self::report_misspelt_field), for
    /// `value` written `depth` objects or lists inside the value given.
    fn report_misspelt_in(
        &mut self,
        value: &Expr,
        given: &Ty,
        target: &Ty,
        written: Option<Span>,
        depth: usize,
    ) -> bool {
        match (crate::function::unparenthesized(value), given) {
            (Expr::Block(block), given) => {
                // A block that ends with an expression gives its value.
                if let Some(Stmt::Expr(last)) = block.statements().last() {
                    return last.expr().is_some_and(|last| {
                        self.report_misspelt_in(&last, given, target, written, depth)
                    });
                }
                let Ty::Object(object) = given else {
                    return false;
                };
                let expected = ObjectTargets::of(target);
                let mut left_out = None;
                for (name, ty) in object.fields() {
                    let lost = !expected.takes(name);
                    let inner = if lost {
                        None
                    } else {
                        expected.inner(ty, name, depth)
                    };
                    if !lost && inner.is_none() {
                        continue;
                    }
                    let field = block.statements().find_map(|statement| match statement {
                        Stmt::Binding(binding)
                            if binding.let_token().is_none() && binding.prefix().is_none() =>
                        {
                            let found = binding.name()?;
                            (found.text()?.as_str() == &**name).then_some(binding)
                        }
                        _ => None,
                    });
                    let Some(field) = field else {
                        continue;
                    };
                    if let Some(inner) = inner {
                        if let Some(value) = field.value()
                            && self.report_misspelt_in(&value, ty, &inner, None, depth + 1)
                        {
                            return true;
                        }
                        continue;
                    }
                    let left_out = left_out.get_or_insert_with(|| expected.left_out(object));
                    let (Some(meant), Some(found)) = (misspelt(name, left_out), field.name())
                    else {
                        continue;
                    };
                    let shown = match written {
                        Some(written) => self.written_type(target, written),
                        None => target.to_string(),
                    };
                    let field_span = self.span(found.syntax());
                    self.report(lost_field(name, field_span, &shown, target, Some(meant)));
                    return true;
                }
                false
            }
            (Expr::List(list), Ty::Tuple(items)) => {
                let Some(element) = target.element() else {
                    return false;
                };
                // Each item written has its own type unless one is spread.
                let written_items: Vec<ListItem> = list.items().collect();
                written_items.len() == items.len()
                    && written_items.iter().zip(items.iter()).any(|(item, ty)| {
                        matches!(item, ListItem::Expr(item)
                            if self.report_misspelt_in(item, ty, &element, None, depth + 1))
                    })
            }
            _ => false,
        }
    }

    /// Reports `name`, at `span`, which names no type.
    fn unknown_type(&mut self, name: &str, span: Span) {
        // An enum family can be looked up without resolving an ordinary
        // type expression first. Preserve the loader's error in that case.
        if let Some((id, _)) = self.scopes.lookup(name)
            && let Some(crate::module::Imported::Nothing(path)) = self.imported.get(&id)
        {
            self.missing_import(*path);
            return;
        }
        let mut diagnostic = Diagnostic::error(format!("there is no type {}", quoted(name)), span)
            .with_note(
                "the built-in types are `Int`, `Float`, `Bool`, `String`, `None`, `Any`, `Never`, `Range`, `Callable`, `List<T>`, `Type<T>` and `Thunk<R>`",
            );
        let names: Vec<String> = self
            .scopes
            .scopes
            .iter()
            .flat_map(|scope| scope.names.iter())
            .filter(|(_, id)| self.scopes.bindings[id.0].ty_binding.is_some())
            .map(|(name, _)| name.to_string())
            .collect();
        if let Some(similar) = similar(name, names.iter().map(String::as_str)) {
            diagnostic = diagnostic.with_possible_suggestion(
                format!("a type with a similar name exists: {}", quoted(similar)),
                span,
                name::display(similar),
            );
        }
        self.report(diagnostic);
    }
}

/// How deep objects and lists written inside a value are looked through
/// for a misspelt field.
const DEEPEST_MISSPELT: usize = 16;

/// The report of `name`, written at `span` in an object given the type
/// `target`, which lacks it. `shown` names the type, and `similar` is a
/// field of it that `name` may have been meant for.
fn lost_field(
    name: &str,
    span: Span,
    shown: &str,
    target: &Ty,
    similar: Option<&str>,
) -> Diagnostic {
    let mut diagnostic = Diagnostic::error(
        format!(
            "{} is not a field of `{shown}`, so it is most likely a typo",
            quoted(name)
        ),
        span,
    );
    if shown != target.to_string() {
        diagnostic = diagnostic.with_note(format!("`{shown}` is `{target}`"));
    }
    let mut diagnostic =
        diagnostic.with_note("the value made would lose the field, so it is reported");
    if let Some(similar) = similar {
        diagnostic = diagnostic.with_possible_suggestion(
            format!("a field with a similar name exists: {}", quoted(similar)),
            span,
            name::display(similar),
        );
    }
    diagnostic
}

/// The object types that an object given a type can become: those among
/// the type's members.
struct ObjectTargets<'t>(Cow<'t, [Ty]>);

impl<'t> ObjectTargets<'t> {
    fn of(target: &'t Ty) -> Self {
        Self(target.members())
    }

    fn objects(&self) -> impl Iterator<Item = &ObjectTy> {
        self.0.iter().filter_map(|member| match member {
            Ty::Object(object) => Some(&**object),
            _ => None,
        })
    }

    /// Whether an object of one of them can have the field `name`.
    fn takes(&self, name: &str) -> bool {
        self.objects()
            .any(|object| object.field(name).is_some() || object.takes(name))
    }

    /// The fields of theirs that `written` leaves out, required or not:
    /// what a name it has and they lack may have been meant for.
    fn left_out(&self, written: &ObjectTy) -> Vec<Arc<str>> {
        self.objects()
            .flat_map(|object| {
                let optional = object.optional_fields();
                object.fields().iter().cloned().chain(optional)
            })
            .map(|(name, _)| name)
            .filter(|name| written.field(name).is_none())
            .collect()
    }

    /// The type wanted of the field `name`, of type `given`, of an object
    /// written `depth` deep, if the field can itself be an object or a
    /// list written in place and there is one type for it to become.
    fn inner(&self, given: &Ty, name: &str, depth: usize) -> Option<Ty> {
        if depth >= DEEPEST_MISSPELT || !matches!(given, Ty::Object(_) | Ty::Tuple(_)) {
            return None;
        }
        let mut objects = self.objects();
        let only = objects.next()?;
        objects.next().is_none().then(|| only.lookup(name))?
    }
}

/// The field among `left_out` that `name` most likely misspells: the one
/// closest to it in spelling, if any is close. A name of one or two
/// characters is as close to many names it was never meant for, as `id` is
/// to `ip`, so it misspells none.
fn misspelt<'n>(name: &str, left_out: &'n [Arc<str>]) -> Option<&'n str> {
    name.chars().nth(2)?;
    similar(name, left_out.iter().map(|name| &**name))
}

/// Whether a value of type `given`, `depth` deep in one given the type
/// `target`, has an object that loses a field whose name is close to that
/// of a field it leaves out.
fn loses_misspelt_field(given: &Ty, target: &Ty, depth: usize) -> bool {
    match given {
        Ty::Object(object) => {
            let expected = ObjectTargets::of(target);
            let mut left_out = None;
            object.fields().iter().any(|(name, ty)| {
                if !expected.takes(name) {
                    let left_out = left_out.get_or_insert_with(|| expected.left_out(object));
                    return misspelt(name, left_out).is_some();
                }
                expected
                    .inner(ty, name, depth)
                    .is_some_and(|inner| loses_misspelt_field(ty, &inner, depth + 1))
            })
        }
        Ty::Tuple(items) => target.element().is_some_and(|element| {
            depth < DEEPEST_MISSPELT
                && items
                    .iter()
                    .any(|ty| loses_misspelt_field(ty, &element, depth + 1))
        }),
        _ => false,
    }
}

/// The members of implicit enums among these alternatives.
fn implicit_members(members: &[Ty]) -> impl Iterator<Item = &Arc<NamedTy>> {
    members.iter().filter_map(|member| match member {
        Ty::Named(named) if named.def.is_implicit() => Some(named),
        _ => None,
    })
}

/// `name`, a type's name, as it is written: a member's as its enum's name
/// and its own, each in backticks if it must be.
pub(crate) fn shown_name(name: &str) -> String {
    name.split("::")
        .map(|part| name::display(part).into_owned())
        .collect::<Vec<_>>()
        .join("::")
}

/// Whether `ty` holds a trait anywhere in its structure or its parameters'
/// bounds. A guarded bound can lead back to the same parameter, as in
/// `T: List<T>`. Inspect each bound once and keep looking in the others.
fn holds_trait(ty: &Ty) -> bool {
    if matches!(ty, Ty::Any) {
        return false;
    }
    let mut followed = HashSet::new();
    let mut pending = Vec::new();
    let mut bound = ty.clone();
    loop {
        if each_named(&bound, &mut |named| named.def.is_trait()) {
            return true;
        }
        bound.any_var(|var| {
            if followed.insert(Arc::as_ptr(var)) {
                pending.push(var.bound());
            }
            false
        });
        let Some(next) = pending.pop() else {
            return false;
        };
        bound = next;
    }
}

/// Whether unfolding this declaration can go on forever without
/// entering a structure. Keep the declaration first on the path.
pub(crate) fn unguarded(def: &TypeDef) -> bool {
    let mut path = vec![def.id().clone()];
    unguarded_in(
        &def.target(),
        &mut path,
        Some(&mut HashSet::new()),
        &mut Vec::new(),
    )
}

fn unguarded_in(
    ty: &Ty,
    path: &mut Vec<DeclId>,
    mut seen: Option<&mut HashSet<*const TypeDef>>,
    finished: &mut Vec<Arc<NamedTy>>,
) -> bool {
    match ty {
        Ty::Union(members) => members
            .iter()
            .any(|member| unguarded_in(member, path, seen.as_deref_mut(), finished)),
        Ty::Named(named) => {
            if path.first() == Some(named.def.id()) {
                return true;
            }
            if !named.def.is_resolved() {
                return false;
            }
            // Id<Id<Int>> reaches Id twice, but only because the
            // argument itself names Id. If Id's declaration cannot
            // lead back to Id, keep following the argument. A real
            // cycle through the enclosing type must still be caught,
            // as in `type Bad = Id<Id<Bad>>`.
            let repeated = path.contains(named.def.id());
            if repeated {
                if named.args.is_empty() || References::default().recursive(&named.def) {
                    return true;
                }
                // With Twice<T> = T | T, expanding Twice<Twice<...>>
                // along every path would double the work at each step.
                // Reuse only a completed check of the same arguments.
                if finished.contains(named) {
                    return false;
                }
            }
            // Several arms of a union can lead through the same aliases.
            // As long as no argument adds names to this path, a second
            // visit will follow exactly the same declarations. From a
            // use like Id<Other>, though, the argument itself can expose
            // a cycle, so follow that path independently.
            if named.def.is_implicit()
                || named
                    .args
                    .iter()
                    .any(|arg| matches!(arg, Ty::Named(_) | Ty::Union(_) | Ty::Error))
            {
                seen = None;
            }
            if let Some(visited) = &mut seen
                && !visited.insert(Arc::as_ptr(&named.def))
            {
                return false;
            }
            path.push(named.def.id().clone());
            let found = unguarded_in(named.payload(), path, seen, finished);
            path.pop();
            if repeated && !found {
                finished.push(named.clone());
            }
            found
        }
        _ => false,
    }
}

/// Following the bound of a type parameter must reach something other
/// than that parameter. Other parameters, aliases and union alternatives
/// can lead back to it. A trait is a constraint in its own right:
/// `T: Plus<T, T>` does not require expanding its implementing types.
fn circular_bound(var: &TypeVar, bound: &Ty) -> bool {
    if !bound.holds_var() {
        return false;
    }
    let mut pending = vec![bound.clone()];
    let mut followed = HashSet::new();
    let mut aliases = HashSet::new();
    let mut references = References::default();
    while let Some(ty) = pending.pop() {
        match ty {
            Ty::Var(other) if other.id() == var.id() => return true,
            Ty::Var(other) if followed.insert(other.id().clone()) => pending.push(other.bound()),
            Ty::Union(items) => pending.extend_from_slice(&items),
            Ty::Named(named) if !named.def.is_trait() && named.def.is_resolved() => {
                // The bound retains the uses and their payloads for
                // this walk. Unlike unguarded(), we seek one fixed
                // parameter, independent of the path through aliases.
                if let Some(key) = AppliedAlias::in_declaration(&named)
                    && !aliases.insert(key)
                {
                    continue;
                }
                // A declaration's typeof can reach this bound before
                // recursion checks finish. Skip invalid aliases pending
                // their own diagnostic, but follow guarded ones. In
                // Node<T> = T | { next: Node<T> }, the naked T can still
                // lead straight back to the parameter we are binding.
                if !named.def.recursion_checked()
                    && references.recursive(&named.def)
                    && unguarded(&named.def)
                {
                    continue;
                }
                pending.push(named.payload().clone());
            }
            _ => {}
        }
    }
    false
}

/// A use, in the meaning of the generic declaration `def`, of a type
/// that refers back to `def`, whose arguments would make each step into
/// it a new type: one of its arguments holds a parameter of `def` without
/// being that parameter as it is, as `T<List<X>>` in `type T<X> = { next:
/// T<List<X>>? }` does. Each type the steps reach then has arguments made
/// only of `def`'s own and of types that hold none of them, of which
/// there are few: so without such a use, unfolding the type ends.
pub(crate) fn growing_reference(def: &TypeDef) -> Option<Ty> {
    if def.params.is_empty() {
        return None;
    }
    let own = |arg: &Ty| matches!(arg, Ty::Var(var) if def.params.contains(var));
    let mut found = None;
    each_named(&def.target(), &mut |named| {
        let back = named.def.id() == def.id()
            || (named.def.is_resolved()
                && refers_to(
                    &named.def.target(),
                    def.id(),
                    &mut vec![named.def.id().clone()],
                ));
        if back
            && named
                .args
                .iter()
                .any(|arg| !own(arg) && holds_param(arg, &def.params))
        {
            found = Some(Ty::Named(named.clone()));
            return true;
        }
        false
    });
    found
}

/// A use, in `ty`, the type an `impl` of the trait `def` with type
/// parameters is for, of a type that refers back to `def`, whose arguments
/// would make each step into the trait's meaning a new type: one holds a
/// type parameter of the `impl`, among `vars`, without being that
/// parameter as it is, as `A<List<T>>` in `impl<T> A<T> for { next:
/// A<List<T>>? }` does. It is the rule [`growing_reference`] keeps for a
/// generic type, for the `impl`s a trait means.
pub(crate) fn growing_head(ty: &Ty, def: &TypeDef, vars: &[Arc<crate::ty::TypeVar>]) -> Option<Ty> {
    if vars.is_empty() {
        return None;
    }
    let own = |arg: &Ty| matches!(arg, Ty::Var(var) if vars.contains(var));
    let mut found = None;
    each_named(ty, &mut |named| {
        let back = named.def.id() == def.id()
            || (named.def.is_resolved()
                && refers_to(
                    &named.def.target(),
                    def.id(),
                    &mut vec![named.def.id().clone()],
                ));
        if back
            && named
                .args
                .iter()
                .any(|arg| !own(arg) && holds_param(arg, vars))
        {
            found = Some(Ty::Named(named.clone()));
            return true;
        }
        false
    });
    found
}

/// Whether `ty` holds one of `params`.
fn holds_param(ty: &Ty, params: &[Arc<crate::ty::TypeVar>]) -> bool {
    let each = |ty: &Ty| holds_param(ty, params);
    match ty {
        Ty::Var(var) => params.contains(var),
        Ty::Named(named) => named.args.iter().any(each),
        Ty::List(element) | Ty::Type(element) | Ty::Exact(element) => each(element),
        Ty::Tuple(items) | Ty::Union(items) => items.iter().any(each),
        Ty::Object(object) => {
            object.fields().iter().any(|(_, ty)| each(ty))
                || object.spreads().iter().any(each)
                || object.keyed_fields().iter().any(|(_, ty)| each(ty))
                || object.rests().iter().any(|(key, ty)| each(key) || each(ty))
        }
        Ty::Function(function) => {
            function.params.iter().any(|param| each(&param.ty)) || each(&function.result)
        }
        _ => false,
    }
}

/// Calls `found` with each use of a declared type in `ty`, as written,
/// without looking into what any means, until it gives `true`; then
/// gives `true`.
fn each_named(ty: &Ty, found: &mut dyn FnMut(&Arc<crate::NamedTy>) -> bool) -> bool {
    each_named_in(ty, found, &mut Visits::default())
}

fn each_named_in(
    ty: &Ty,
    found: &mut dyn FnMut(&Arc<crate::NamedTy>) -> bool,
    visits: &mut Visits,
) -> bool {
    if visits.repeated(ty) {
        return false;
    }
    if let Ty::Named(named) = ty
        && found(named)
    {
        return true;
    }
    let mut each = |ty: &Ty| each_named_in(ty, found, visits);
    match ty {
        Ty::Named(named) => named.args.iter().any(each),
        Ty::List(element) | Ty::Type(element) | Ty::Exact(element) => each(element),
        Ty::Tuple(items) | Ty::Union(items) => items.iter().any(each),
        Ty::Object(object) => {
            object.fields().iter().any(|(_, ty)| each(ty))
                || object.spreads().iter().any(&mut each)
                || object.keyed_fields().iter().any(|(_, ty)| each(ty))
                || object.rests().iter().any(|(key, ty)| each(key) || each(ty))
        }
        Ty::Function(function) => {
            function.params.iter().any(|param| each(&param.ty)) || each(&function.result)
        }
        _ => false,
    }
}

/// Whether `ty` refers to the declaration `id` anywhere, through the
/// declarations it names, none of which is on `path` twice.
pub(crate) fn refers_to(ty: &Ty, id: &DeclId, path: &mut Vec<DeclId>) -> bool {
    reaches(ty, id, path, &mut References::default())
}

/// The declarations reached by one search. Widening asks about each
/// alias in turn while the block's meanings are still being declared.
/// When a search found no cycles at all, none of the declarations it
/// traversed can refer back to themselves.
#[derive(Default)]
pub(crate) struct References {
    visited: HashSet<*const TypeDef>,
    cycle: bool,
}

impl References {
    pub(crate) fn recursive(&mut self, def: &TypeDef) -> bool {
        if self.visited.contains(&std::ptr::from_ref(def)) {
            return false;
        }
        let found = reaches(&def.target(), def.id(), &mut Vec::new(), self);
        if found || self.cycle {
            self.visited.clear();
            self.cycle = false;
        }
        found
    }
}

fn reaches(ty: &Ty, id: &DeclId, path: &mut Vec<DeclId>, references: &mut References) -> bool {
    // A declaration's inferred meaning can share the same subtree
    // through many fields. Only keep its addresses while it is borrowed.
    reaches_in(ty, id, path, references, &mut Visits::default())
}

fn reaches_in(
    ty: &Ty,
    id: &DeclId,
    path: &mut Vec<DeclId>,
    references: &mut References,
    visits: &mut Visits,
) -> bool {
    if visits.repeated(ty) {
        return false;
    }
    let mut each = |ty: &Ty| reaches_in(ty, id, path, references, visits);
    match ty {
        Ty::Named(named) => {
            if named.def.id() == id {
                return true;
            }
            if named.args.iter().any(&mut each) {
                return true;
            }
            if path.contains(named.def.id()) {
                references.cycle = true;
                return false;
            }
            if !(named.def.is_resolved() || named.def.is_implicit()) {
                return false;
            }
            // Arguments belong to the use, but the declaration's written
            // target has the same outgoing references however we reached
            // it. An implicit member instead carries its own payload. Keep
            // the path test alone while one is on the path.
            if !named.def.is_implicit()
                && !path.iter().any(|id| matches!(id, DeclId::Member(..)))
                && !references.visited.insert(Arc::as_ptr(&named.def))
            {
                return false;
            }
            path.push(named.def.id().clone());
            // A member of an implicit enum holds its fields itself.
            let target = if named.def.is_implicit() {
                named.payload().clone()
            } else {
                named.def.target()
            };
            let found = reaches(&target, id, path, references);
            path.pop();
            found
        }
        Ty::List(element) | Ty::Type(element) | Ty::Exact(element) => each(element),
        Ty::Tuple(items) | Ty::Union(items) => items.iter().any(each),
        Ty::Object(object) => {
            object.fields().iter().any(|(_, ty)| each(ty))
                || object.keyed_fields().iter().any(|(_, ty)| each(ty))
                || object.rests().iter().any(|(key, ty)| each(key) || each(ty))
        }
        Ty::Function(function) => {
            function.params.iter().any(|param| each(&param.ty)) || each(&function.result)
        }
        _ => false,
    }
}
