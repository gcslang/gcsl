//! Traits, `impl` blocks and methods.
//!
//! A trait describes behavior: `type ToString = trait { fn toString():
//! String }`. Its members are definitions, and one with a body is a
//! default method, which a type that implements the trait gets without
//! writing it. An `impl` block gives a type methods: `impl ToString for
//! Version { … }` implements a trait, and `impl Version { … }` adds other
//! methods. Its type can be any type: an `impl` applies to every value
//! whose type fits inside it, however that type was spelled.
//!
//! # A trait as a type
//!
//! A trait is the set of every value whose type implements it, which is
//! the union, as written, of the types its `impl`s are for. So it is
//! another name for that union, as an alias is, and fitting, narrowing and
//! `x is ToString` all go through it. A trait's meaning is known once every
//! `impl` is: `impl`s are written only at the top level of a file, and are
//! all gathered when the file begins, after the prelude's, before any code
//! is checked. Where an `impl` is visible will depend on modules, which
//! are not built: until they are, every `impl` is visible everywhere. See
//! [`Checker::collect_impls`].
//!
//! # Methods
//!
//! Each method is a definition, checked where it is first used, like any
//! other, whose first input is `this`, the value it is called on. Inside an
//! `impl`, `This` is a type parameter bounded by the `impl`'s type, which a
//! call gives the type of the value it is called on, so a method that
//! returns `this` keeps the caller's exact type. Inside a trait, `This` is
//! a type parameter bounded by the trait, so a default method is checked
//! once, against what the trait offers, as a generic function is.
//!
//! # Finding a method
//!
//! `value.name` finds the methods called `name` from the type of `value`.
//! Each member of that type, with aliases, traits and type parameters
//! taken as what they stand for, takes the most specific method whose
//! `impl`'s type it fits inside, and a member that is an enum takes, too,
//! those of `impl`s for its members. When one method serves every member,
//! the call is to it. Otherwise the call is found while the program runs:
//! the value is tested against each method's `impl`'s type, most specific
//! first, and the last takes every value left. So a value whose type is a
//! trait, an enum or a type parameter finds the method of the type it has,
//! whether that is a distinct type, an enum's member, an object told by
//! its fields or a built-in type.
//!
//! A value whose type is a trait, or a type parameter or an enum bounded by
//! one, has the trait's members, typed as the trait writes them, whatever
//! `impl`s there are, and a call finds the method among that trait's
//! `impl`s alone. So a default method can call another member before any
//! `impl` is written.
//!
//! A method of a trait that takes `This` is given a value of the type of
//! the value it is called on. When the call is found while the program
//! runs, the type parameter the call was checked with can stand for a
//! union, so the call checks that the argument is of the type of the
//! method it found, and fails if it is not.

use std::collections::HashMap;
use std::sync::Arc;

use gcsl2_diagnostics::{Diagnostic, Span, TextRange};
use gcsl2_runtime::ir::{ArmTest, BodyId, NodeId, NodeKind};
use gcsl2_syntax::ast::{FnDef, ImplDecl, MemberList, NameRef, Pattern, StaticValue, Stmt};
use gcsl2_syntax::name;

use crate::block::{BindingId, BindingInfo};
use crate::expr::{Operand, quoted};
use crate::function::{DefId, Owner};
use crate::named::{TypeBinding, shown_name};
use crate::test::Test;
use crate::ty::{DeclId, DefKind, FnTy, NamedTy, ParamTy, Role, TypeDef, TypeVar};
use crate::{Checker, SlotAt, Ty, Typed};

/// A trait.
#[derive(Clone)]
pub(crate) struct TraitInfo {
    pub(crate) def: Arc<TypeDef>,
    /// `This` inside the trait: a type parameter bounded by the trait.
    pub(crate) this: Arc<TypeVar>,
    pub(crate) members: Vec<TraitMember>,
    /// Where it is declared.
    pub(crate) span: Span,
}

/// A member of a trait.
#[derive(Clone)]
pub(crate) struct TraitMember {
    pub(crate) name: Arc<str>,
    /// Where its name is.
    pub(crate) span: Span,
    /// Where its `fn` is written.
    pub(crate) syntax: crate::Place,
    /// Its type, with the trait's `This` in it; `None` if it is wrong.
    pub(crate) ty: Option<Arc<FnTy>>,
    /// Its default method, if it has a body.
    pub(crate) default: Option<DefId>,
}

/// What made an `impl`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ImplKind {
    /// An `impl` block.
    Written,
    /// The trait an enum is bounded by, for the whole enum: each member
    /// that has no `impl` of its own takes the trait's default methods
    /// from it. It is the least specific of the trait's `impl`s, and does
    /// not conflict with them.
    Defaults,
}

/// An `impl` block.
#[derive(Clone)]
pub(crate) struct ImplInfo {
    /// The trait it implements, if it implements one.
    pub(crate) trait_def: Option<Arc<TypeDef>>,
    /// The type it gives methods to, as written, with its type parameters
    /// in it.
    pub(crate) ty: Ty,
    /// That type with each type parameter replaced by its bound: the type
    /// of every value the `impl` applies to.
    pub(crate) bounded: Ty,
    /// Its type parameters, as in `impl<T>`.
    pub(crate) vars: Vec<Arc<TypeVar>>,
    /// `This` inside it: a type parameter bounded by its type.
    pub(crate) this: Arc<TypeVar>,
    pub(crate) methods: Vec<ImplMethod>,
    statics: Vec<StaticDecl>,
    /// Where it is: from `impl` to the type it is for.
    pub(crate) span: Span,
    /// Where it is written, if it is written.
    pub(crate) syntax: Option<crate::Place>,
    pub(crate) kind: ImplKind,
    /// Whether it is reported as conflicting with another, so that it is
    /// left out when methods are found, rather than reported again.
    pub(crate) broken: bool,
    /// Whether it is the prelude's.
    pub(crate) prelude: bool,
    /// Whether it is found everywhere: it is the prelude's, or written in
    /// the directory of its type or of its trait. Any other is an
    /// extension, found only where it is in scope: see
    /// [`Checker::visible`].
    pub(crate) global: bool,
    /// The unit it is written in, if it is written in one.
    pub(crate) unit: Option<crate::module::UnitId>,
}

impl ImplInfo {
    fn has_statics(&self) -> bool {
        !self.statics.is_empty() || self.methods.iter().any(|method| method.is_static)
    }

    fn member_names(&self) -> impl Iterator<Item = (&Arc<str>, Span, bool)> {
        self.methods
            .iter()
            .map(|method| (&method.name, method.span, method.is_static))
            .chain(
                self.statics
                    .iter()
                    .map(|value| (&value.name, value.span, true)),
            )
    }
}

/// A method of an `impl` block.
#[derive(Clone)]
pub(crate) struct ImplMethod {
    pub(crate) name: Arc<str>,
    pub(crate) source: DefId,
    pub(crate) is_static: bool,
    /// Where its name is.
    pub(crate) span: Span,
}

#[derive(Clone)]
pub(crate) struct StaticDecl {
    name: Arc<str>,
    pub(crate) binding: BindingId,
    syntax: crate::Place,
    span: Span,
}

#[derive(Clone)]
pub(crate) struct StaticComputed {
    slot: Option<SlotAt>,
    ty: Ty,
    throws: Ty,
}

/// A method that a value can have: the `impl` it comes from, and its body.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Candidate {
    pub(crate) index: usize,
    pub(crate) source: DefId,
}

/// The candidates for methods of one name, by what their `impl`s' types
/// can fit and be fit by, so that finding a method looks only at those
/// whose `impl` a value's type could fit: see [`declarations_reached`].
/// Each list holds places in the name's candidates, in order.
#[derive(Clone, Default)]
pub(crate) struct MethodIndex {
    /// Those whose `impl`'s type is a distinct type, an enum or an
    /// explicit member, by its declaration's identity.
    by_declaration: HashMap<DeclId, Vec<usize>>,
    /// The rest.
    others: Vec<usize>,
    /// Each candidate, by the declarations its `impl`'s type can fit as
    /// a distinct type, an enum or a member, unless it can fit any.
    fitting: HashMap<DeclId, Vec<usize>>,
    /// Those whose `impl`'s type can fit any.
    fitting_any: Vec<usize>,
}

/// `lists` merged into one list of places, in order, each once.
fn merged<'a>(lists: impl IntoIterator<Item = &'a Vec<usize>>) -> Vec<usize> {
    let mut places: Vec<usize> = lists.into_iter().flatten().copied().collect();
    places.sort_unstable();
    places.dedup();
    places
}

/// The declarations of distinct types, enums and members that a value of
/// `ty` can be a value of, for fitting one of them: `false` if it could be
/// any, as an error could, or if it cannot be told.
///
/// A type fits a distinct type, an enum or an explicit member only if it
/// is that type, given types, a member of that enum, an error or `Never`,
/// or a union of such, or if what it stands for does: an alias's meaning,
/// or a distinct type's or member's payload, or an enum's bound. See
/// `Fitting::fits` in [`ty`](crate::ty). So the declarations found by
/// following those are the only ones it can fit. A member of an implicit
/// enum fits by its name, and a type that refers to itself by unfolding,
/// so neither is followed.
fn declarations_reached(ty: &Ty, found: &mut Vec<DeclId>, depth: usize) -> bool {
    match ty {
        Ty::Error | Ty::Never => false,
        Ty::Union(members) => {
            !members.is_empty()
                && members
                    .iter()
                    .all(|member| declarations_reached(member, found, depth))
        }
        Ty::Named(named) => {
            let def = &named.def;
            if def.is_implicit() || def.is_recursive() || depth > 32 {
                return false;
            }
            if !def.is_alias() {
                found.push(def.id().clone());
                if let Some(family) = def.family() {
                    found.push(family.id().clone());
                }
            }
            declarations_reached(named.payload(), found, depth + 1)
        }
        _ => true,
    }
}

/// The declarations `ty` can fit, as [`declarations_reached`] finds them,
/// or `None` if it could fit any.
fn reached(ty: &Ty) -> Option<Vec<DeclId>> {
    let mut found = Vec::new();
    declarations_reached(ty, &mut found, 0).then_some(found)
}

/// The declaration of `ty`, if it is a distinct type, an enum or an
/// explicit member, which only what reaches it fits.
fn nominal_declaration(ty: &Ty) -> Option<&DeclId> {
    match ty {
        Ty::Named(named) if !named.def.is_alias() && !named.def.is_implicit() => {
            Some(named.def.id())
        }
        _ => None,
    }
}

/// The methods of one name the values of a type have.
pub(crate) enum Lookup {
    /// None of them has one.
    None,
    /// Every one has one: the candidates, most specific first. A value
    /// takes the first whose `impl`'s type it is of; the last takes every
    /// value left.
    Found(Vec<Candidate>),
    /// Some have one and these do not.
    Partial(Ty),
    /// Values of this type have two, and neither is more specific.
    Ambiguous(Ty, Candidate, Candidate),
}

/// What `object.name` is: see [`Checker::member_kind`].
pub(crate) enum MemberKind {
    /// A `static fn` of the type the object is, with the types its
    /// `impl`'s type parameters take.
    Static(DefId, HashMap<DeclId, Ty>),
    /// A static value and the `impl` that declares it.
    StaticValue(usize, StaticDecl),
    /// A member of a trait the object's type is, or is bounded by, with
    /// its type on the object.
    Trait(Arc<TypeDef>, Arc<FnTy>),
    /// The methods of that name values of the object's type have: if
    /// there are none, a field is read.
    Methods(Lookup),
}

/// A method found while the program runs, as the call of it needs to
/// know: the value it is called on, and for each candidate, its `impl`'s
/// type and its value, so that a call can check the arguments that must be
/// of that type.
pub(crate) struct Dispatch {
    receiver: SlotAt,
    /// Each candidate's `impl`'s type, and the function value, bound to the
    /// value it is called on.
    arms: Vec<(Ty, NodeId)>,
    /// The parameters whose types mention `This`, with their types as the
    /// trait writes them.
    this_params: Vec<(usize, Ty)>,
    /// The trait's `This`, if `this_params` holds any.
    this_var: Option<DeclId>,
    /// The type `This` stands for at the call.
    this_ty: Ty,
    /// The method, as errors name it.
    shown: Arc<str>,
}

/// A trait's member, as an `impl` is checked against it: its name, its
/// type, whether it has a default, and its signature as written.
type MemberSummary = (Arc<str>, Option<Arc<FnTy>>, bool, String);

/// The prelude's traits, which the language uses itself.
#[derive(Clone, Default)]
pub(crate) struct Prelude {
    pub(crate) to_string: Option<Arc<TypeDef>>,
    pub(crate) debug: Option<Arc<TypeDef>>,
    /// `Error`, what a failure throws.
    pub(crate) error: Option<Arc<TypeDef>>,
    /// `Error::Message`, what `throw "text"` throws.
    pub(crate) error_message: Option<Arc<TypeDef>>,
    /// The members of `Error` for the language's own failures, by name.
    pub(crate) members: std::collections::HashMap<&'static str, Arc<TypeDef>>,
}

impl Checker<'_> {
    // Traits.

    /// Declares the trait `def` declares, whose members `list` holds: its
    /// `This`, and a definition for each default method, in the current
    /// block. Its members' types are worked out by
    /// [`resolve_trait`](Self::resolve_trait), once every type of the
    /// block is declared.
    pub(crate) fn declare_trait(&mut self, def: &Arc<TypeDef>, list: &MemberList, span: Span) {
        let this = self.type_var_at(span, Role::TraitThis, "This");
        this.set_bound(Ty::Named(Arc::new(NamedTy::new(def.clone(), Vec::new()))));
        let mut members: Vec<TraitMember> = Vec::new();
        for syntax in list.members() {
            if let Some(word) = syntax.static_token() {
                self.report(
                    Diagnostic::error(
                        "a trait cannot require a `static fn` yet",
                        Span::new(self.file, word.text_range()),
                    )
                    .with_note("a trait's members are methods, called on a value"),
                );
                continue;
            }
            if let Some(word) = syntax.extern_token() {
                self.report(
                    Diagnostic::error(
                        "a trait's member is not `extern`",
                        Span::new(self.file, word.text_range()),
                    )
                    .with_note("a trait says what its types' methods are; an `impl` of it for an `extern type` can declare an `extern fn`"),
                );
                continue;
            }
            let Some(name_node) = syntax.name() else {
                continue;
            };
            let Some(name) = name_node.text() else {
                continue;
            };
            let name: Arc<str> = name.into();
            let name_span = self.span(name_node.syntax());
            if let Some(first) = members.iter().find(|member| member.name == name) {
                self.report(
                    Diagnostic::error(
                        format!("the trait's member {} is declared twice", quoted(&name)),
                        name_span,
                    )
                    .with_label(first.span, "first declared here"),
                );
                continue;
            }
            let default = match syntax.body() {
                Some(_) => self.declare_method(&syntax, Owner::Trait(def.id().clone())),
                None => None,
            };
            members.push(TraitMember {
                name,
                span: name_span,
                syntax: crate::Place::new(self.file, syntax.syntax()),
                ty: None,
                default,
            });
        }
        let info = TraitInfo {
            def: def.clone(),
            this,
            members,
            span,
        };
        if self.traits.insert(def.id().clone(), info).is_none() {
            self.trait_order.push(def.id().clone());
        }
    }

    /// Works out the types of the members of the trait declared by `def`,
    /// which [`declare_trait`](Self::declare_trait) declared.
    pub(crate) fn resolve_trait(&mut self, def: &TypeDef) {
        let Some(info) = self.traits.get(def.id()) else {
            return;
        };
        let this = info.this.clone();
        let span = info.span;
        let syntaxes: Vec<FnDef> = info
            .members
            .iter()
            .map(|member| self.fn_def(&member.syntax))
            .collect();
        self.scopes.push();
        self.declare_type_binding("This".into(), span, TypeBinding::Plain(Ty::Var(this)));
        let types: Vec<Option<Arc<FnTy>>> = syntaxes
            .iter()
            .map(|syntax| self.written_signature(syntax).map(Arc::new))
            .collect();
        self.scopes.scopes.pop();
        let info = self.traits.get_mut(def.id()).expect("declared above");
        for (member, ty) in info.members.iter_mut().zip(types) {
            member.ty = ty;
        }
    }

    /// The type a trait's member's signature, `syntax`, writes: every
    /// parameter's type and the result's must be written, since a trait is
    /// an interface. `None` if one is not, or is wrong, having reported
    /// it.
    pub(crate) fn written_signature(&mut self, syntax: &FnDef) -> Option<FnTy> {
        let type_vars = self.type_vars(syntax.type_params().as_ref());
        if syntax.type_params().is_some() {
            self.scopes.push();
            self.declare_type_params(&type_vars, syntax.type_params().as_ref());
        }
        let mut ok = true;
        let mut params = Vec::new();
        for param in syntax.params().iter().flat_map(|list| list.params()) {
            let name = match param.pattern() {
                Some(Pattern::Name(name)) => name.text().map(Arc::from),
                _ => None,
            };
            let ty = match param.ty() {
                Some(annotation) => self.annotation(&annotation),
                None => {
                    self.report(
                        Diagnostic::error(
                            "a trait's member needs the type of each parameter written",
                            self.span(param.syntax()),
                        )
                        .with_help("write its type after its name, as in `count: Int`"),
                    );
                    None
                }
            };
            let Some(ty) = ty else {
                ok = false;
                continue;
            };
            let escaping = param.escaping().is_some()
                || (matches!(ty, Ty::Function(_)) && param.rest().is_some());
            params.push(ParamTy {
                name,
                ty,
                default: param.default().is_some(),
                rest: param.rest().is_some(),
                escaping,
            });
        }
        let result = match syntax.result() {
            Some(result) => self.type_expr(&result, true),
            None => {
                let at = syntax.name().map_or_else(
                    || self.span(syntax.syntax()),
                    |name| self.span(name.syntax()),
                );
                self.report(
                    Diagnostic::error("a trait's member needs its result's type written", at)
                        .with_note("a trait is an interface, so its members' types are written")
                        .with_help("write the result's type after the parameters, as in `fn area(): Float`"),
                );
                None
            }
        };
        if syntax.type_params().is_some() {
            self.scopes.scopes.pop();
        }
        let result = result?;
        // A call through a trait finds its method while the program runs,
        // so it can throw anything, unless the member says what.
        let throws = self.throws_clause(syntax.throws(), true)?;
        ok.then(|| FnTy {
            type_params: type_vars,
            params,
            result,
            ordered: syntax.arrow().is_some(),
            throws,
        })
    }

    /// The trait a name in an `impl`'s trait position stands for: a trait,
    /// or an enum whose bound is one, which means that trait.
    fn trait_of(&self, ty: &Ty) -> Option<Arc<TypeDef>> {
        let Ty::Named(named) = ty else {
            return None;
        };
        if named.def.is_trait() {
            return Some(named.def.clone());
        }
        self.enum_traits.get(named.def.id()).cloned()
    }

    /// Records that `family`, an enum, is bounded by `trait_def`: each
    /// member must implement it, and one with no `impl` of its own takes
    /// its default methods.
    pub(crate) fn bound_enum_by_trait(
        &mut self,
        family: &Arc<TypeDef>,
        trait_def: Arc<TypeDef>,
        span: Span,
    ) {
        self.enum_traits
            .insert(family.id().clone(), trait_def.clone());
        let ty = Ty::Named(Arc::new(NamedTy::new(family.clone(), Vec::new())));
        let this = self.type_var_at(span, Role::BoundThis, "This");
        this.set_bound(ty.clone());
        self.impls.push(ImplInfo {
            trait_def: Some(trait_def),
            bounded: ty.clone(),
            ty,
            vars: Vec::new(),
            this,
            methods: Vec::new(),
            statics: Vec::new(),
            span,
            syntax: None,
            kind: ImplKind::Defaults,
            broken: false,
            prelude: self.in_prelude,
            global: true,
            unit: None,
        });
    }

    /// Opens a scope for a method of `owner`, with what it sees: its
    /// `impl`'s type parameters, and `This`. Returns the type of `this`,
    /// unless it is a `static fn`, which has none.
    ///
    /// In a method, `This` is a type parameter bounded by its `impl`'s type,
    /// which a call gives the type of the value it is called on. A `static
    /// fn` is called on no value, so there `This` is the `impl`'s type.
    pub(crate) fn enter_owner(&mut self, owner: Owner) -> Option<Ty> {
        self.enter_member_owner(owner, false)
    }

    fn enter_member_owner(&mut self, owner: Owner, static_value: bool) -> Option<Ty> {
        self.scopes.push();
        match owner {
            Owner::Impl { index, is_static } => {
                let info = &self.impls[index];
                let (vars, this, ty, span) = (
                    info.vars.clone(),
                    info.this.clone(),
                    info.ty.clone(),
                    info.span,
                );
                let dependent_this = static_value && crate::infer::mentions(&ty, &vars);
                for var in vars {
                    let name = var.name.clone();
                    let binding = if static_value {
                        TypeBinding::StaticParameter
                    } else {
                        TypeBinding::Plain(Ty::Var(var))
                    };
                    self.declare_type_binding(name, span, binding);
                }
                let (binding, receiver) = if is_static {
                    (ty, None)
                } else {
                    (Ty::Var(this.clone()), Some(Ty::Var(this)))
                };
                let binding = if dependent_this {
                    TypeBinding::StaticParameter
                } else {
                    TypeBinding::Plain(binding)
                };
                self.declare_type_binding("This".into(), span, binding);
                receiver
            }
            Owner::Trait(id) => {
                let (this, span) = {
                    let info = &self.traits[&id];
                    (info.this.clone(), info.span)
                };
                self.declare_type_binding(
                    "This".into(),
                    span,
                    TypeBinding::Plain(Ty::Var(this.clone())),
                );
                Some(Ty::Var(this))
            }
        }
    }

    // `impl` blocks.

    /// Gathers the `impl` blocks among `statements`, a file's top level,
    /// and then works out what each trait means: see
    /// [`finish_traits`](Self::finish_traits).
    pub(crate) fn collect_impls(&mut self, statements: &[Stmt]) {
        self.collect_impls_in(statements, None);
    }

    /// Gathers the `impl` blocks among `statements`, each in the file
    /// `files` pairs with it, if they are a unit's.
    pub(crate) fn collect_impls_in(
        &mut self,
        statements: &[Stmt],
        files: Option<&[gcsl2_diagnostics::FileId]>,
    ) {
        for (index, statement) in statements.iter().enumerate() {
            if let Stmt::Impl(decl) = statement {
                if let Some(files) = files {
                    self.switch_file(files[index]);
                }
                self.register_impl(decl);
            }
        }
    }

    /// Registers `decl`, an `impl` block at the top level of a file.
    fn register_impl(&mut self, decl: &ImplDecl) {
        let Some(self_ty_syntax) = decl.self_ty() else {
            return;
        };
        if let Some(word) = decl.default_token() {
            self.report(Diagnostic::error(
                "a `default impl` cannot be written yet",
                Span::new(self.file, word.text_range()),
            ));
            return;
        }
        let start = decl.syntax().text_range().start();
        let header = TextRange::new(start, self_ty_syntax.syntax().text_range().end());
        let span = Span::new(self.file, header);
        let vars = self.type_vars(decl.type_params().as_ref());
        self.scopes.push();
        self.declare_type_params(&vars, decl.type_params().as_ref());
        let trait_def = match decl.trait_ty() {
            Some(written) => {
                let Some(ty) = self.type_expr(&written, true) else {
                    self.scopes.scopes.pop();
                    return;
                };
                match self.trait_of(&ty) {
                    Some(def) => Some(def),
                    None => {
                        let at = self.span(written.syntax());
                        self.report(
                            Diagnostic::error(format!("`{ty}` is not a trait"), at)
                                .with_note("`impl Trait for Type` implements a trait; `impl Type` adds other methods")
                                .with_note(format!("it is {}", ty.with_article())),
                        );
                        self.scopes.scopes.pop();
                        return;
                    }
                }
            }
            None => None,
        };
        let ty = self.type_expr(&self_ty_syntax, true);
        self.scopes.scopes.pop();
        let Some(ty) = ty else {
            return;
        };
        if !self.in_prelude
            && let (Some(trait_def), Some(debug)) = (&trait_def, &self.prelude.debug)
            && trait_def.id() == debug.id()
        {
            self.report(
                Diagnostic::error("`Debug` cannot be implemented", span).with_note(
                    "the language gives every value its debug form, which `debugString()` gives",
                ),
            );
            return;
        }
        let bounds: HashMap<DeclId, Ty> = vars
            .iter()
            .map(|var| (var.id().clone(), var.bound()))
            .collect();
        let bounded = ty.substitute(&bounds);
        let this = self.type_var_at(span, Role::ImplThis, "This");
        this.set_bound(ty.clone());
        let index = self.impls.len();
        // Found everywhere if it is written where its type or its trait is
        // declared.
        let unit = self.unit_at(self.scopes.scopes.len() - 1);
        let declared_here =
            |def: &Arc<TypeDef>| unit.is_some() && self.type_units.get(def.id()).copied() == unit;
        let own_type = match &ty {
            Ty::Named(named) => declared_here(&named.def),
            _ => false,
        };
        let global = self.in_prelude
            || unit.is_none()
            || own_type
            || trait_def.as_ref().is_some_and(declared_here);
        self.impls.push(ImplInfo {
            trait_def,
            ty,
            bounded,
            vars,
            this,
            methods: Vec::new(),
            statics: Vec::new(),
            span,
            syntax: Some(crate::Place::new(self.file, decl.syntax())),
            kind: ImplKind::Written,
            broken: false,
            prelude: self.in_prelude,
            global,
            unit,
        });
        let mut methods: Vec<ImplMethod> = Vec::new();
        for syntax in decl.members().iter().flat_map(MemberList::members) {
            let is_static = syntax.static_token().is_some();
            let Some(def) = self.declare_method(&syntax, Owner::Impl { index, is_static }) else {
                continue;
            };
            let name = self.def_name(def);
            let name_span = syntax.name().map_or(span, |name| self.span(name.syntax()));
            if let Some(first) = methods.iter().find(|method| method.name == name) {
                self.report(
                    Diagnostic::error(format!("{} is defined twice", quoted(&name)), name_span)
                        .with_label(first.span, "first defined here"),
                );
                continue;
            }
            methods.push(ImplMethod {
                name,
                source: def,
                is_static,
                span: name_span,
            });
        }
        self.impls[index].methods = methods;
        for syntax in decl.members().iter().flat_map(MemberList::static_values) {
            self.declare_static(index, &syntax);
        }
    }

    fn declare_static(&mut self, index: usize, syntax: &StaticValue) {
        let Some(name_node) = syntax.name() else {
            return;
        };
        let Some(name) = name_node.text() else { return };
        let span = self.span(name_node.syntax());
        let info = &self.impls[index];
        let prior = info
            .methods
            .iter()
            .find(|method| method.name.as_ref() == name)
            .map(|method| method.span)
            .or_else(|| {
                info.statics
                    .iter()
                    .find(|value| value.name.as_ref() == name)
                    .map(|value| value.span)
            });
        if let Some(prior) = prior {
            let (first, second) = if prior.range.start() < span.range.start() {
                (prior, span)
            } else {
                (span, prior)
            };
            self.report(
                Diagnostic::error(format!("{} is defined twice", quoted(&name)), second)
                    .with_label(first, "first defined here"),
            );
            return;
        }
        let name: Arc<str> = name.into();
        let binding = BindingId(self.scopes.bindings.len());
        let current = self.version(None, Ty::Error, span);
        self.scopes.bindings.push(BindingInfo {
            name: name.clone(),
            name_span: span,
            local: true,
            mut_range: None,
            written: None,
            declared: Ty::Error,
            current,
            read: true,
            assigned: false,
            def: None,
            call_only: None,
            ty_binding: None,
            attached: None,
        });
        self.note_static_binding(binding);
        self.impls[index].statics.push(StaticDecl {
            name,
            binding,
            syntax: crate::Place::new(self.file, syntax.syntax()),
            span,
        });
    }

    fn note_static_binding(&mut self, binding: BindingId) {
        if let Some(recorder) = &mut self.recorder {
            let prior = recorder
                .declaring
                .replace((crate::facts::Role::StaticValue, true));
            self.note_binding(binding, false);
            self.recorder.as_mut().expect("recording").declaring = prior;
        }
    }

    /// Works out what each trait means, now that every `impl` is known:
    /// the union of the types its `impl`s are for. Then reports `impl`s
    /// that conflict, and the members of enums bounded by traits that do
    /// not implement them.
    pub(crate) fn finish_traits(&mut self) {
        // In the order they are declared, so that what is reported does not
        // depend on a map's order. Which trait of a cycle of them is
        // reported depends on it.
        let ids = self.trait_order.clone();
        for id in &ids {
            let types: Vec<Ty> = self
                .impls
                .iter()
                .filter(|info| info.trait_def.as_ref().is_some_and(|def| def.id() == id))
                .map(|info| info.bounded.clone())
                .collect();
            let def = self.traits[id].def.clone();
            def.set_target(Ty::written_union(types));
        }
        for id in &ids {
            let def = self.traits[id].def.clone();
            if crate::named::unguarded(&def.target(), &mut vec![id.clone()]) {
                let span = self.traits[id].span;
                self.report(
                    Diagnostic::error(
                        format!("the `impl`s of `{}` are for itself", shown_name(&def.name)),
                        span,
                    )
                    .with_note(
                        "a trait is the union of the types its `impl`s are for, so an `impl` of a trait for itself, directly or through other traits, names nothing",
                    ),
                );
                def.set_target(Ty::Error);
            } else if crate::named::refers_to(&def.target(), id, &mut Vec::new()) {
                def.set_recursive();
            }
        }
        if !self.traits_ready {
            self.traits_ready = true;
            self.report_conflicts();
            self.index_methods();
            let members = std::mem::take(&mut self.members_to_check);
            for (member, span) in members {
                self.check_member_implements(&member, span);
            }
            for pending in std::mem::take(&mut self.pending_bounds) {
                if !pending.arg.fits(&pending.bound) {
                    self.report_bound(
                        &pending.param,
                        &pending.owner,
                        &pending.arg,
                        &pending.bound,
                        pending.span,
                    );
                }
            }
        } else {
            self.index_methods();
        }
    }

    /// Lists, for each method's name, the `impl`s that give a method of
    /// that name, and where its body is: one written in the `impl`, or its
    /// trait's default.
    fn index_methods(&mut self) {
        let mut index: HashMap<Arc<str>, Vec<Candidate>> = HashMap::new();
        let mut statics: HashMap<Arc<str>, Vec<usize>> = HashMap::new();
        for (position, info) in self.impls.iter().enumerate() {
            for value in &info.statics {
                statics
                    .entry(value.name.clone())
                    .or_default()
                    .push(position);
            }
            for method in &info.methods {
                if method.is_static {
                    let positions = statics.entry(method.name.clone()).or_default();
                    if positions.last() != Some(&position) {
                        positions.push(position);
                    }
                    continue;
                }
                index
                    .entry(method.name.clone())
                    .or_default()
                    .push(Candidate {
                        index: position,
                        source: method.source,
                    });
            }
            let Some(trait_def) = &info.trait_def else {
                continue;
            };
            let Some(trait_info) = self.traits.get(trait_def.id()) else {
                continue;
            };
            for member in &trait_info.members {
                let Some(default) = member.default else {
                    continue;
                };
                if info.methods.iter().any(|method| method.name == member.name) {
                    continue;
                }
                index
                    .entry(member.name.clone())
                    .or_default()
                    .push(Candidate {
                        index: position,
                        source: default,
                    });
            }
        }
        *self.method_index = index
            .iter()
            .map(|(name, candidates)| {
                let mut found = MethodIndex::default();
                for (place, candidate) in candidates.iter().enumerate() {
                    let bounded = &self.impls[candidate.index].bounded;
                    match nominal_declaration(bounded) {
                        Some(id) => found
                            .by_declaration
                            .entry(id.clone())
                            .or_default()
                            .push(place),
                        None => found.others.push(place),
                    }
                    match reached(bounded) {
                        Some(ids) => {
                            for id in ids {
                                let places = found.fitting.entry(id).or_default();
                                if places.last() != Some(&place) {
                                    places.push(place);
                                }
                            }
                        }
                        None => found.fitting_any.push(place),
                    }
                }
                (name.clone(), found)
            })
            .collect();
        *self.methods = index;
        *self.statics = statics;
    }

    /// Reports `impl`s of one trait that both apply to some value, and
    /// methods of one name in `impl` blocks of types that share values,
    /// neither more specific than the other.
    fn report_conflicts(&mut self) {
        // Two `impl`s, each for a distinct type, an enum or a member, share
        // values only if one's type fits the other's, so only if one's
        // declaration is reached from the other's type: only those pairs,
        // and those with any other `impl`, are compared, in the same order.
        let shapes: Vec<Option<(DeclId, Vec<DeclId>)>> = self
            .impls
            .iter()
            .map(|info| {
                let id = nominal_declaration(&info.bounded)?.clone();
                Some((id, reached(&info.bounded)?))
            })
            .collect();
        let mut by_declaration: HashMap<DeclId, Vec<usize>> = HashMap::new();
        let mut reaching: HashMap<DeclId, Vec<usize>> = HashMap::new();
        let mut others: Vec<usize> = Vec::new();
        for (later, shape) in shapes.iter().enumerate() {
            let earlier_ones = match shape {
                Some((id, ids)) => {
                    let found = merged(
                        std::iter::once(&others)
                            .chain(ids.iter().filter_map(|id| by_declaration.get(id)))
                            .chain(reaching.get(id)),
                    );
                    by_declaration.entry(id.clone()).or_default().push(later);
                    for reached in ids {
                        reaching.entry(reached.clone()).or_default().push(later);
                    }
                    found
                }
                None => {
                    others.push(later);
                    (0..later).collect()
                }
            };
            for earlier in earlier_ones {
                let (a, b) = (&self.impls[earlier], &self.impls[later]);
                if a.kind != ImplKind::Written || b.kind != ImplKind::Written {
                    continue;
                }
                if !may_overlap(&a.bounded, &b.bounded) {
                    continue;
                }
                if (a.global || b.global || a.unit == b.unit)
                    && (a.has_statics() || b.has_statics())
                    && a.bounded.same_as(&b.bounded)
                {
                    let conflicts: Vec<_> = b
                        .member_names()
                        .filter_map(|(name, span, is_static)| {
                            let (_, prior, _) =
                                a.member_names().find(|(other, _, prior_static)| {
                                    (is_static || *prior_static) && name == *other
                                })?;
                            Some((name.clone(), span, prior))
                        })
                        .collect();
                    for (name, span, prior) in conflicts {
                        self.report(
                            Diagnostic::error(
                                format!("{} is defined twice for this type", quoted(&name)),
                                span,
                            )
                            .with_label(prior, "first defined here"),
                        );
                    }
                }
                let (a, b) = (&self.impls[earlier], &self.impls[later]);
                let more_specific = |x: &Ty, y: &Ty| nominal(x) && x.fits(y) && !y.fits(x);
                let nested =
                    more_specific(&a.bounded, &b.bounded) || more_specific(&b.bounded, &a.bounded);
                let (a_span, b_span) = (a.span, b.span);
                match (&a.trait_def, &b.trait_def) {
                    (Some(x), Some(y)) if x.id() == y.id() && !nested => {
                        let name = shown_name(&x.name);
                        let diagnostic = Diagnostic::error(
                            format!("two `impl`s of `{name}` apply to some of the same values"),
                            b_span,
                        )
                        .with_label(a_span, "the other `impl`")
                        .with_note(if a.bounded.same_as(&b.bounded) {
                            format!(
                                "both are for `{}`, so its values would have two of each method",
                                b.ty
                            )
                        } else {
                            format!(
                                "`{}` and `{}` share values, so a value of both would have two of each method",
                                a.ty, b.ty
                            )
                        })
                        .with_note(
                            "only an `impl` for a distinct type or an enum's member can be inside another's type: it is the more specific",
                        );
                        self.report(diagnostic);
                        self.impls[later].broken = true;
                    }
                    (None, None) => {
                        let same: Vec<(Arc<str>, Span)> = b
                            .methods
                            .iter()
                            .filter(|method| !method.is_static)
                            .filter(|method| {
                                a.methods
                                    .iter()
                                    .any(|other| !other.is_static && other.name == method.name)
                            })
                            .map(|method| (method.name.clone(), method.span))
                            .collect();
                        let comparable = a.bounded.fits(&b.bounded) || b.bounded.fits(&a.bounded);
                        let identical = a.bounded.same_as(&b.bounded);
                        if same.is_empty() || (comparable && !identical) {
                            continue;
                        }
                        // Extensions in different directories clash only
                        // where both are in scope, at a call.
                        if !a.global && !b.global && a.unit != b.unit {
                            continue;
                        }
                        // The type's own method wins over an extension's.
                        if identical && a.global != b.global {
                            let (own, extension) = if a.global {
                                (earlier, later)
                            } else {
                                (later, earlier)
                            };
                            self.warn_hidden_extension(own, extension, &same);
                            continue;
                        }
                        let (a_ty, b_ty) = (a.ty.clone(), b.ty.clone());
                        for (name, span) in same {
                            let first = self.impls[earlier]
                                .methods
                                .iter()
                                .find(|method| method.name == name)
                                .map_or(a_span, |method| method.span);
                            let note = if identical {
                                format!("both are methods of `{b_ty}`")
                            } else {
                                format!(
                                    "`{a_ty}` and `{b_ty}` share values, and neither fits inside the other, so neither method is more specific"
                                )
                            };
                            self.report(
                                Diagnostic::error(
                                    format!(
                                        "two methods {} apply to some of the same values",
                                        quoted(&name)
                                    ),
                                    span,
                                )
                                .with_label(first, "the other method")
                                .with_note(note),
                            );
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    /// The first method, if any, of the trait `family`, an enum, is bounded
    /// by, that has no default.
    pub(crate) fn required_without_default(&self, family: &TypeDef) -> Option<Arc<str>> {
        let trait_def = self.enum_traits.get(family.id())?;
        self.traits[trait_def.id()]
            .members
            .iter()
            .find(|member| member.default.is_none())
            .map(|member| member.name.clone())
    }

    /// Checks the default methods of the trait `decl` declares, or that
    /// the enum it declares is bounded by, where it is written, if nothing
    /// used them before.
    pub(crate) fn trait_statement(&mut self, decl: &gcsl2_syntax::ast::TypeDecl) {
        let names = decl.names();
        let [name] = &names[..] else {
            return;
        };
        let Some(text) = name.text() else {
            return;
        };
        let Some(&id) = self.scopes.current().names.get(text.as_str()) else {
            return;
        };
        let Some(TypeBinding::Decl(def)) = self.scopes.bindings[id.0].ty_binding.clone() else {
            return;
        };
        let trait_id = if def.is_trait() {
            def.id()
        } else {
            match self.enum_traits.get(def.id()) {
                Some(bound) if decl.trait_members().is_some() => bound.id(),
                _ => return,
            }
        };
        let defaults: Vec<(DefId, Span)> = self.traits[trait_id]
            .members
            .iter()
            .filter_map(|member| Some((member.default?, member.span)))
            .collect();
        for (default, span) in defaults {
            self.method_type(default, span);
            self.verify_reads(default);
        }
    }

    /// Reports `member`, an enum's member declared at `span`, if its enum
    /// is bounded by a trait that it does not implement: one with a method
    /// that has no default, for which it has no `impl` of its own.
    pub(crate) fn check_member_implements(&mut self, member: &Arc<TypeDef>, span: Span) {
        if !self.traits_ready {
            self.members_to_check.push((member.clone(), span));
            return;
        }
        let Some(family) = member.family() else {
            return;
        };
        let Some(trait_def) = self.enum_traits.get(family.id()).cloned() else {
            return;
        };
        let required: Vec<(Arc<str>, String)> = self.traits[trait_def.id()]
            .members
            .iter()
            .filter(|member| member.default.is_none())
            .map(|member| {
                (
                    member.name.clone(),
                    self.fn_def(&member.syntax).syntax().text().to_string(),
                )
            })
            .collect();
        if required.is_empty() {
            return;
        }
        let ty = Ty::Named(Arc::new(NamedTy::new(member.clone(), Vec::new())));
        let implemented = self.impls.iter().any(|info| {
            info.kind == ImplKind::Written
                && info
                    .trait_def
                    .as_ref()
                    .is_some_and(|def| def.id() == trait_def.id())
                && ty.fits(&info.bounded)
        });
        if implemented {
            return;
        }
        let shown = shown_name(&member.name);
        let family_shown = shown_name(&family.name);
        let names: Vec<String> = required.iter().map(|(name, _)| quoted(name)).collect();
        let stubs: String = required
            .iter()
            .map(|(_, signature)| format!("    {signature} {{\n    }}\n"))
            .collect();
        let at = Span::new(span.file, TextRange::empty(self.statement_end(span)));
        self.report(
            Diagnostic::error(
                format!("`{shown}` must implement `{family_shown}`"),
                span,
            )
            .with_note(format!(
                "`{family_shown}` is bounded by a trait, which every member must implement, and it has no default for {}",
                names.join(", ")
            ))
            .with_possible_suggestion(
                "write an `impl` for it",
                at,
                format!("\n\nimpl {family_shown} for {shown} {{\n{stubs}}}"),
            ),
        );
    }

    /// The end of the statement that `span` is in, at the top level of its
    /// file.
    fn statement_end(&self, span: Span) -> gcsl2_diagnostics::TextSize {
        let token = self
            .source
            .token_at_offset(span.range.start())
            .right_biased();
        token
            .and_then(|token| {
                token.parent_ancestors().find(|node| {
                    node.parent()
                        .is_some_and(|parent| parent.kind() == gcsl2_syntax::SyntaxKind::Root)
                })
            })
            .map_or(span.range.end(), |node| node.text_range().end())
    }

    /// `decl`, an `impl` block, where it is written: it must be at the top
    /// level of a file, and give every member its trait requires, each
    /// with a type that fits. Its methods are checked here, if nothing
    /// used them before.
    pub(crate) fn impl_statement(&mut self, decl: &ImplDecl) {
        if self.scopes.scopes.len() - 1 != self.file_scope {
            let span = decl.syntax().first_token().map_or_else(
                || self.span(decl.syntax()),
                |token| Span::new(self.file, token.text_range()),
            );
            self.report(
                Diagnostic::error("an `impl` can only be written at the top level of a file", span)
                    .with_note(
                        "every `impl` is known before any code is checked, so that a value's methods do not depend on where it is used",
                    ),
            );
            return;
        }
        let place = crate::Place::new(self.file, decl.syntax());
        let Some(index) = self
            .impls
            .iter()
            .position(|info| info.syntax.as_ref() == Some(&place))
        else {
            return;
        };
        let methods: Vec<(Arc<str>, DefId, bool, Span)> = self.impls[index]
            .methods
            .iter()
            .map(|method| {
                (
                    method.name.clone(),
                    method.source,
                    method.is_static,
                    method.span,
                )
            })
            .collect();
        for (_, def, _, span) in &methods {
            self.method_type(*def, *span);
            self.verify_reads(*def);
        }
        let Some(trait_def) = self.impls[index].trait_def.clone() else {
            return;
        };
        self.check_conformance(index, &trait_def, &methods);
    }

    /// Reports what `impl` block `index` of `trait_def` lacks, and the
    /// methods it gives that are not the trait's or whose types do not fit
    /// the trait's.
    fn check_conformance(
        &mut self,
        index: usize,
        trait_def: &Arc<TypeDef>,
        methods: &[(Arc<str>, DefId, bool, Span)],
    ) {
        let trait_name = shown_name(&trait_def.name);
        let (trait_this, members): (Arc<TypeVar>, Vec<MemberSummary>) = {
            let info = &self.traits[trait_def.id()];
            (
                info.this.clone(),
                info.members
                    .iter()
                    .map(|member| {
                        (
                            member.name.clone(),
                            member.ty.clone(),
                            member.default.is_some(),
                            self.fn_def(&member.syntax).syntax().text().to_string(),
                        )
                    })
                    .collect(),
            )
        };
        let impl_this = self.impls[index].this.clone();
        let span = self.impls[index].span;
        for (name, source, is_static, at) in methods {
            if *is_static {
                self.report(
                    Diagnostic::error(
                        format!("`static fn` {} belongs in an `impl` without a trait", quoted(name)),
                        *at,
                    )
                    .with_note(format!(
                        "`impl {trait_name} for …` gives the members of `{trait_name}`, and a trait cannot require a `static fn` yet"
                    )),
                );
                continue;
            }
            let Some((_, wanted, _, _)) = members.iter().find(|(member, ..)| member == name) else {
                self.report(
                    Diagnostic::error(
                        format!("{} is not a member of `{trait_name}`", quoted(name)),
                        *at,
                    )
                    .with_note(format!(
                        "`impl {trait_name} for …` gives the members of `{trait_name}`; other methods go in an `impl` of their own, as in `impl {} {{ … }}`",
                        self.impls[index].ty
                    )),
                );
                continue;
            };
            let Some(wanted) = wanted else {
                continue;
            };
            let Some(given) = self.method_type(*source, *at) else {
                continue;
            };
            // The trait's `This` is this `impl`'s.
            let mut map: HashMap<DeclId, Ty> = HashMap::new();
            map.insert(trait_this.id().clone(), Ty::Var(impl_this.clone()));
            if wanted.type_params.len() == given.type_params.len() {
                for (theirs, mine) in wanted.type_params.iter().zip(&given.type_params) {
                    map.insert(theirs.id().clone(), Ty::Var(mine.clone()));
                }
            }
            let wanted = match Ty::Function(wanted.clone()).substitute(&map) {
                Ty::Function(function) => function,
                _ => unreachable!("a callable stays one"),
            };
            // Arguments are given by position when the program runs, so a
            // parameter can be named as the method needs, as in `_other`.
            let unnamed = |function: &FnTy| {
                Ty::Function(Arc::new(FnTy {
                    params: function
                        .params
                        .iter()
                        .map(|param| ParamTy {
                            name: None,
                            ..param.clone()
                        })
                        .collect(),
                    ..function.clone()
                }))
            };
            let fits = wanted.type_params.len() == given.type_params.len()
                && unnamed(&given).fits(&unnamed(&wanted));
            if !fits {
                let shown_wanted = wanted.to_string();
                self.report(
                    Diagnostic::error(
                        format!("{} does not fit `{trait_name}`'s member", quoted(name)),
                        *at,
                    )
                    .with_note(format!("this is `{given}`"))
                    .with_note(format!("`{trait_name}` wants `{shown_wanted}`")),
                );
            }
        }
        let missing: Vec<(Arc<str>, String)> = members
            .iter()
            .filter(|(name, _, has_default, _)| {
                !has_default && !methods.iter().any(|(given, ..)| given == name)
            })
            .map(|(name, _, _, signature)| (name.clone(), signature.clone()))
            .collect();
        if missing.is_empty() {
            return;
        }
        let names: Vec<String> = missing.iter().map(|(name, _)| quoted(name)).collect();
        let mut diagnostic = Diagnostic::error(
            format!("this `impl` of `{trait_name}` lacks {}", join_names(&names)),
            span,
        )
        .with_note(format!(
            "`{trait_name}` has no default for {}, so every `impl` must give {}",
            if missing.len() == 1 { "it" } else { "them" },
            if missing.len() == 1 { "it" } else { "them" },
        ));
        if let Some(fix) = self.stub_fix(index, &missing) {
            diagnostic = diagnostic.with_possible_suggestion(
                format!("add {}", if missing.len() == 1 { "it" } else { "them" }),
                fix.0,
                fix.1,
            );
        }
        self.report(diagnostic);
    }

    /// A fix that adds to `impl` block `index` a method with an empty body
    /// for each of `missing`, a member's name and signature: where, and
    /// what.
    fn stub_fix(&self, index: usize, missing: &[(Arc<str>, String)]) -> Option<(Span, String)> {
        let list = self
            .impl_decl(self.impls[index].syntax.as_ref()?)
            .members()?;
        let close = list
            .syntax()
            .last_token()
            .filter(|token| token.kind() == gcsl2_syntax::SyntaxKind::RBrace)?;
        let before = close.prev_token();
        let own_line = before.as_ref().is_some_and(|token| {
            token.kind() == gcsl2_syntax::SyntaxKind::Whitespace && token.text().contains('\n')
        });
        let stubs: String = missing
            .iter()
            .map(|(_, signature)| format!("    {signature} {{\n    }}\n"))
            .collect();
        if own_line {
            let token = before.expect("checked above");
            let line_start = token.text_range().start()
                + gcsl2_diagnostics::TextSize::from(
                    u32::try_from(token.text().rfind('\n').expect("checked above") + 1)
                        .expect("a line is shorter than 2 ** 32 bytes"),
                );
            Some((Span::new(self.file, TextRange::empty(line_start)), stubs))
        } else {
            // The space before the `}`, if any, is replaced, so that no line
            // ends in one.
            let start = before
                .filter(|token| token.kind() == gcsl2_syntax::SyntaxKind::Whitespace)
                .map_or(close.text_range().start(), |token| {
                    token.text_range().start()
                });
            Some((
                Span::new(self.file, TextRange::new(start, close.text_range().start())),
                format!("\n{stubs}"),
            ))
        }
    }

    // Finding methods.

    /// Whether `info`, an `impl`, is visible to the code being checked,
    /// so that its methods are found on a value of a type it names.
    ///
    /// One written in the directory of its type or of its trait, or in the
    /// prelude, is visible everywhere. Any other, an extension, is visible
    /// where its directory's names are: in its directory, the directories
    /// below it, which see the names above them, and the files that import
    /// its directory.
    pub(crate) fn visible(&self, info: &ImplInfo) -> bool {
        if info.global {
            return true;
        }
        let Some(unit) = info.unit else {
            return true;
        };
        self.unit_stack.contains(&unit)
            || self
                .file_imports
                .get(&self.file)
                .is_some_and(|imports| imports.contains(&unit))
    }

    /// The methods called `name` that values of type `ty` have, from the
    /// `impl`s `allowed` lets through.
    ///
    /// A value whose type is a trait, a type parameter, an enum or `Any`
    /// finds its method by what it is while the program runs, among every
    /// `impl`: one visible where the value was given that type made it
    /// fit. Any other finds its method among the `impl`s visible here.
    pub(crate) fn find_methods(
        &self,
        ty: &Ty,
        name: &str,
        allowed: &dyn Fn(&ImplInfo) -> bool,
    ) -> Lookup {
        let (Some(all), Some(index)) = (self.methods.get(name), self.method_index.get(name)) else {
            return Lookup::None;
        };
        let restrict = !found_by_value(ty);
        let passes = |place: &usize| {
            let info = &self.impls[all[*place].index];
            !info.broken && (!restrict || self.visible(info)) && allowed(info)
        };
        let mut chosen: Vec<Candidate> = Vec::new();
        let mut lacking: Vec<Ty> = Vec::new();
        let mut any = false;
        for member in receiver_members(ty) {
            // Only the `impl`s whose types the member can fit, as far as
            // their declarations tell.
            let places = match reached(&member) {
                Some(ids) => merged(
                    std::iter::once(&index.others)
                        .chain(ids.iter().filter_map(|id| index.by_declaration.get(id))),
                ),
                None => (0..all.len()).collect(),
            };
            let covering: Vec<Candidate> = places
                .iter()
                .filter(|place| passes(place))
                .map(|place| all[*place])
                .filter(|candidate| member.fits(&self.impls[candidate.index].bounded))
                .collect();
            let inside: Vec<Candidate> = match &member {
                Ty::Named(named) if matches!(named.def.kind, DefKind::Enum { .. }) => merged(
                    std::iter::once(&index.fitting_any).chain(index.fitting.get(named.def.id())),
                )
                .iter()
                .filter(|place| passes(place))
                .map(|place| all[*place])
                .filter(|candidate| {
                    let bounded = &self.impls[candidate.index].bounded;
                    bounded.fits(&member) && !member.fits(bounded)
                })
                .collect(),
                _ => Vec::new(),
            };
            match self.most_specific(&covering) {
                Err((a, b)) => return Lookup::Ambiguous(member, a, b),
                Ok(Some(best)) => {
                    any = true;
                    chosen.push(best);
                }
                Ok(None) => {
                    if inside.is_empty() || !self.enum_has_method(&member, name) {
                        lacking.push(member.clone());
                    } else {
                        any = true;
                    }
                }
            }
            chosen.extend(inside);
        }
        if !any {
            return Lookup::None;
        }
        if !lacking.is_empty() {
            return Lookup::Partial(Ty::union(lacking));
        }
        let mut unique: Vec<Candidate> = Vec::new();
        for candidate in chosen {
            if !unique.contains(&candidate) {
                unique.push(candidate);
            }
        }
        Lookup::Found(self.by_specificity(unique))
    }

    /// The unit of an extension's `impl` that gives values of type `ty` a
    /// method called `name`, but is not visible here, if there is one.
    pub(crate) fn hidden_extension(&self, ty: &Ty, name: &str) -> Option<crate::module::UnitId> {
        self.methods.get(name)?.iter().find_map(|candidate| {
            let info = &self.impls[candidate.index];
            (!info.broken && !self.visible(info) && ty.fits(&info.bounded))
                .then_some(info.unit)
                .flatten()
        })
    }

    /// Warns that the methods of `extension`, an extension's `impl`, named
    /// in `same`, are hidden by those of `own`, the `impl` its type's own
    /// directory writes for the same type.
    fn warn_hidden_extension(&mut self, own: usize, extension: usize, same: &[(Arc<str>, Span)]) {
        for (name, _) in same {
            let span_of = |index: usize| {
                self.impls[index]
                    .methods
                    .iter()
                    .find(|method| method.name == *name)
                    .map_or(self.impls[index].span, |method| method.span)
            };
            let (own_span, extension_span) = (span_of(own), span_of(extension));
            let ty = self.impls[own].ty.clone();
            self.report(
                Diagnostic::warning(
                    format!("this method {} is hidden by `{ty}`'s own", quoted(name)),
                    extension_span,
                )
                .with_label(
                    own_span,
                    "this one, written where the type is declared, wins",
                )
                .with_note("a type's own methods win over those an `impl` elsewhere adds"),
            );
        }
    }

    /// Whether every value of `member`, an enum, has a method called
    /// `name`: its enum is bounded by a trait with that member, which each
    /// member implements.
    fn enum_has_method(&self, member: &Ty, name: &str) -> bool {
        let Ty::Named(named) = member else {
            return false;
        };
        self.enum_traits
            .get(named.def.id())
            .is_some_and(|trait_def| {
                self.traits[trait_def.id()]
                    .members
                    .iter()
                    .any(|member| &*member.name == name)
            })
    }

    /// The most specific of `candidates`, which all apply to one value:
    /// `Ok(None)` if there are none, and the two that are equally specific
    /// if there is not one.
    fn most_specific(
        &self,
        candidates: &[Candidate],
    ) -> Result<Option<Candidate>, (Candidate, Candidate)> {
        let best: Vec<Candidate> = candidates
            .iter()
            .copied()
            .filter(|candidate| {
                !candidates
                    .iter()
                    .any(|other| self.more_specific(*other, *candidate))
            })
            .collect();
        match &best[..] {
            [] => Ok(None),
            [one] => Ok(Some(*one)),
            [first, rest @ ..] => {
                let first_ty = &self.impls[first.index].bounded;
                if let Some(other) = rest
                    .iter()
                    .find(|other| !self.impls[other.index].bounded.same_as(first_ty))
                {
                    return Err((*first, *other));
                }
                // Methods of one type: the type's own wins over an
                // extension's, which is warned about where it is declared.
                // Two of its own are reported there, and the first taken.
                // Two extensions in scope are an error here.
                let own = best
                    .iter()
                    .find(|candidate| self.impls[candidate.index].global);
                match own {
                    Some(own) => Ok(Some(*own)),
                    None => Err((*first, rest[0])),
                }
            }
        }
    }

    /// Whether candidate `a` is more specific than `b`: its `impl`'s type
    /// fits inside `b`'s, and not the other way round. An enum's `impl`
    /// of its trait's defaults is the least specific.
    fn more_specific(&self, a: Candidate, b: Candidate) -> bool {
        let (a, b) = (&self.impls[a.index], &self.impls[b.index]);
        if a.kind == ImplKind::Defaults || b.kind == ImplKind::Defaults {
            return b.kind == ImplKind::Defaults
                && a.kind != ImplKind::Defaults
                && a.bounded.fits(&b.bounded);
        }
        a.bounded.fits(&b.bounded) && !b.bounded.fits(&a.bounded)
    }

    /// `candidates`, the most specific first: each comes before every one
    /// it is more specific than.
    fn by_specificity(&self, mut candidates: Vec<Candidate>) -> Vec<Candidate> {
        let mut ordered = Vec::with_capacity(candidates.len());
        while !candidates.is_empty() {
            let next = candidates
                .iter()
                .position(|candidate| {
                    !candidates
                        .iter()
                        .any(|other| self.more_specific(*other, *candidate))
                })
                .unwrap_or(0);
            ordered.push(candidates.remove(next));
        }
        ordered
    }

    /// `object.name`: a method, if values of the object's type have one of
    /// that name, which then wins over a field; a `static fn`, if the object
    /// is a type with one; otherwise a field. `None` if it cannot be read,
    /// having reported it.
    pub(crate) fn member(
        &mut self,
        object: &Operand,
        name: &str,
        name_ref: &NameRef,
        span: Span,
    ) -> Option<Typed> {
        let lookup = match self.member_kind(&object.ty, name, span) {
            MemberKind::StaticValue(index, value) => {
                let at = self.span(name_ref.syntax());
                self.note_occurrence(at, value.binding, crate::facts::Access::Read);
                let Some(computed) = self.check_static(index, &value, at) else {
                    return Some(Typed::ERROR);
                };
                self.throws(&computed.throws);
                self.note_type(at, &computed.ty);
                let node = computed.slot.map(|slot| self.load(slot, span));
                return Some(Typed {
                    node,
                    ty: computed.ty,
                });
            }
            MemberKind::Static(def, map) => {
                self.note_def_named(name_ref, def);
                let Some((node, function)) = self.method_ref(def, None, span) else {
                    return Some(Typed::ERROR);
                };
                return Some(Typed::new(node, substitute_fn(&function, &map)));
            }
            MemberKind::Trait(trait_def, ty) => {
                if self.recorder.is_some() {
                    let name_span = self.span(name_ref.syntax());
                    self.note_trait_member(name_span, &trait_def, name);
                }
                return self.trait_method_value(object, name, &trait_def, ty, span);
            }
            MemberKind::Methods(lookup) => lookup,
        };
        match lookup {
            Lookup::None => self.read_field(object, name, name_ref, span),
            Lookup::Found(candidates) => {
                // One method found while checking, not while running.
                if let [Candidate { source: def, .. }] = candidates[..] {
                    self.note_def_named(name_ref, def);
                }
                self.method_value(object, name, &candidates, span)
            }
            Lookup::Partial(lacking) => {
                let name_span = self.span(name_ref.syntax());
                let diagnostic = Diagnostic::error(
                    format!("not every value this can be has a method {}", quoted(name)),
                    name_span,
                )
                .with_label(
                    object.span,
                    format!("this can be {}", lacking.with_article()),
                )
                .with_help("narrow the value first, with `is` or `match`");
                self.report(self.blame(diagnostic, &[object.span]));
                None
            }
            Lookup::Ambiguous(member, a, b) => {
                self.report_ambiguous(&member, name, a, b, span);
                None
            }
        }
    }

    /// The trait whose members a value of type `ty` has, if it has one's:
    /// `ty` is the trait, or a type parameter or an enum bounded by it.
    pub(crate) fn receiver_trait(&self, ty: &Ty) -> Option<Arc<TypeDef>> {
        let mut bound = ty.clone();
        loop {
            match &bound {
                Ty::Var(var) => bound = var.bound(),
                Ty::Named(named) if named.def.is_trait() => return Some(named.def.clone()),
                Ty::Named(named) => return self.enum_traits.get(named.def.id()).cloned(),
                _ => return None,
            }
        }
    }

    /// The trait a value of type `ty` has the member `name` of, because
    /// `ty` is the trait, or a type parameter or an enum bounded by it, and
    /// that member's type, called on such a value.
    pub(crate) fn trait_member(&self, ty: &Ty, name: &str) -> Option<(Arc<TypeDef>, Arc<FnTy>)> {
        let trait_def = self.receiver_trait(ty)?;
        let info = self.traits.get(trait_def.id())?;
        let member = info.members.iter().find(|member| &*member.name == name)?;
        let member_ty = member.ty.clone()?;
        let mut map = HashMap::new();
        map.insert(info.this.id().clone(), this_type(ty));
        match substitute_fn(&member_ty, &map) {
            Ty::Function(function) => Some((trait_def, function)),
            _ => None,
        }
    }

    /// The method `name` of `object`, whose type gives it the member of
    /// `trait_def` of that name, whose type is `ty`, read at `span`: the
    /// method of the `impl` of the trait the object's value takes, found
    /// while the program runs if there is more than one.
    pub(crate) fn trait_method_value(
        &mut self,
        object: &Operand,
        name: &str,
        trait_def: &Arc<TypeDef>,
        ty: Arc<FnTy>,
        span: Span,
    ) -> Option<Typed> {
        let id = trait_def.id();
        let lookup = self.find_methods(&object.ty, name, &|info| {
            info.trait_def.as_ref().is_some_and(|def| def.id() == id)
        });
        match lookup {
            Lookup::Found(candidates) => {
                self.method_value_typed(object, name, &candidates, Some(ty), span)
            }
            Lookup::Ambiguous(member, a, b) => {
                self.report_ambiguous(&member, name, a, b, span);
                None
            }
            // No value has the type yet: with no `impl` of the trait, no
            // call of the method is ever made.
            Lookup::None | Lookup::Partial(_) => {
                let node = self.add(NodeKind::Unreachable, span);
                Some(Typed::new(node, Ty::Function(ty)))
            }
        }
    }

    /// Reports that a value of type `member` has two methods called `name`,
    /// `a` and `b`, neither more specific, as a read at `span` finds.
    fn report_ambiguous(
        &mut self,
        member: &Ty,
        name: &str,
        a: Candidate,
        b: Candidate,
        span: Span,
    ) {
        let describe = |info: &ImplInfo| match &info.trait_def {
            Some(def) => format!("`impl {} for {}`", shown_name(&def.name), info.ty),
            None => format!("`impl {}`", info.ty),
        };
        let (a_info, b_info) = (&self.impls[a.index], &self.impls[b.index]);
        let diagnostic = Diagnostic::error(
            format!("{} could be either of two methods", quoted(name)),
            span,
        )
        .with_label(a_info.span, format!("one is in {}", describe(a_info)))
        .with_label(b_info.span, format!("one is in {}", describe(b_info)))
        .with_note(format!(
            "a value of type `{member}` has both, and neither `impl`'s type fits inside the other's"
        ));
        self.report(diagnostic);
    }

    /// What `object.name` is, on a value of type `ty`, read at `span`,
    /// before anything is reported or made of it: a `static fn`, if the
    /// value is a type with one of that name; else a member of a trait the
    /// value's type is, or is bounded by; else the methods of that name
    /// values of its type have, among which none means a field is read.
    /// [`member`](Self::member) acts on it, and listing a type's members
    /// asks it of each name, so that the two agree.
    pub(crate) fn member_kind(&self, ty: &Ty, name: &str, span: Span) -> MemberKind {
        if let Ty::Exact(inner) = ty
            && let Some(member) = self.find_static(inner, name, span)
        {
            return member;
        }
        // A value whose type is a trait, or a type parameter or an enum
        // bounded by one, has the trait's members, whatever its `impl`s.
        if let Some((trait_def, function)) = self.trait_member(ty, name) {
            return MemberKind::Trait(trait_def, function);
        }
        MemberKind::Methods(self.find_methods(ty, name, &|_| true))
    }

    pub(crate) fn unknown_method(
        &self,
        ty: &Ty,
        name: &str,
        span: Span,
        name_span: Span,
    ) -> Option<Diagnostic> {
        let names = if matches!(ty, Ty::Exact(_)) {
            &self.statics
        } else {
            return self.unknown_instance_method(ty, name, span, name_span);
        };
        let visible = names.keys().map(AsRef::as_ref).filter(|candidate| {
            matches!(
                self.member_kind(ty, candidate, span),
                MemberKind::Static(..)
            )
        });
        Self::missing_method(ty, name, name_span, visible)
    }

    fn unknown_instance_method(
        &self,
        ty: &Ty,
        name: &str,
        span: Span,
        name_span: Span,
    ) -> Option<Diagnostic> {
        let trait_names = self
            .receiver_trait(ty)
            .and_then(|def| self.traits.get(def.id()));
        let names = self.methods.keys().map(AsRef::as_ref).chain(
            trait_names
                .into_iter()
                .flat_map(|info| info.members.iter().map(|member| member.name.as_ref())),
        );
        let visible = names.filter(|candidate| {
            matches!(
                self.member_kind(ty, candidate, span),
                MemberKind::Methods(Lookup::Found(_)) | MemberKind::Trait(..)
            )
        });
        Self::missing_method(ty, name, name_span, visible)
    }

    fn missing_method<'a>(
        ty: &Ty,
        name: &str,
        at: Span,
        visible: impl Iterator<Item = &'a str>,
    ) -> Option<Diagnostic> {
        let mut visible = visible.peekable();
        visible.peek()?;
        let mut diagnostic = Diagnostic::error(
            format!("`{}` has no method {}", ty.widen(), quoted(name)),
            at,
        );
        if let Some(candidate) = crate::suggest::similar(name, visible) {
            diagnostic = diagnostic.with_possible_suggestion(
                format!("a method with a similar name exists: {}", quoted(candidate)),
                at,
                name::display(candidate),
            );
        }
        Some(diagnostic)
    }

    /// `ty.name`, where `ty` is a type, read at `span`: its `static fn` of
    /// that name, if it has one, with the types its `impl`'s type
    /// parameters take.
    fn find_static(&self, ty: &Ty, name: &str, span: Span) -> Option<MemberKind> {
        self.statics.get(name)?.iter().find_map(|&position| {
            let info = &self.impls[position];
            if info.broken || !self.visible(info) {
                return None;
            }
            let map = type_args(info, ty, span);
            if !info.ty.substitute(&map).same_as(ty) {
                return None;
            }
            if let Some(value) = info
                .statics
                .iter()
                .find(|value| value.name.as_ref() == name)
            {
                return Some(MemberKind::StaticValue(position, value.clone()));
            }
            let method = info
                .methods
                .iter()
                .find(|method| method.is_static && &*method.name == name)?;
            Some(MemberKind::Static(method.source, map))
        })
    }

    /// Checks a static initializer in its declaration's scope. Its value
    /// is a lazy slot of the owning fragment, shared by every reference.
    fn check_static(
        &mut self,
        index: usize,
        value: &StaticDecl,
        at: Span,
    ) -> Option<StaticComputed> {
        if self.answering {
            // A separate definition answer cannot own a copy of the slot.
            self.unanswerable = true;
            return None;
        }
        let unit = self.impls[index].unit;
        if let Some(unit) = unit {
            self.check_unit(unit);
        }
        if let Some(computed) = self.static_values.get(&value.binding) {
            let computed = computed.clone();
            if computed.is_none() {
                self.report(
                    Diagnostic::error("this static value needs itself", at)
                        .with_label(value.span, "declared here"),
                );
            }
            return computed;
        }
        self.static_values.insert(value.binding, None);
        if self.trials > 0 {
            self.static_log.push(value.binding);
        }
        let suspended = if let Some(unit) = unit {
            self.suspend(unit)
        } else {
            let open = self.builder.open_only(vec![BodyId::ROOT]);
            self.suspend_bodies(open)
        };
        let entered = unit.map(|unit| self.enter_chain(unit));
        let hidden = unit.is_none().then(|| {
            (
                std::mem::take(&mut self.unit_stack),
                self.scopes.scopes.split_off(crate::module::CHAIN_START),
            )
        });
        self.file_scope = self.scopes.scopes.len() - 1;
        self.switch_file(value.span.file);
        self.enter_member_owner(
            Owner::Impl {
                index,
                is_static: true,
            },
            true,
        );
        let syntax = StaticValue::cast(value.syntax.ptr.to_node(&self.root(value.span.file)))
            .expect("a static value declaration");
        self.begin_errors();
        self.begin_steps(false);
        let typed = syntax.value().map_or(Typed::ERROR, |expr| self.expr(&expr));
        self.end_steps();
        let errors = self.end_errors();
        if let Some(place) = errors.ordered {
            self.report(Diagnostic::error(
                "a static value cannot perform ordered work",
                place,
            ));
        }
        let computed = StaticComputed {
            slot: typed.node.map(|node| self.slot(node)),
            ty: typed.ty,
            throws: errors.ty,
        };
        self.scopes.scopes.pop();
        if let Some(entered) = entered {
            self.leave_chain(entered);
        }
        if let Some((units, scopes)) = hidden {
            self.unit_stack = units;
            self.scopes.scopes.extend(scopes);
        }
        self.resume(suspended);
        self.scopes.bindings[value.binding.0].declared = computed.ty.clone();
        self.scopes.bindings[value.binding.0].current.ty = computed.ty.clone();
        self.note_static_binding(value.binding);
        self.static_values
            .insert(value.binding, Some(computed.clone()));
        Some(computed)
    }

    pub(crate) fn check_static_values(&mut self) {
        let values: Vec<_> = self
            .impls
            .iter()
            .enumerate()
            .flat_map(|(index, info)| info.statics.iter().map(move |value| (index, value.clone())))
            .collect();
        for (index, value) in values {
            self.check_static(index, &value, value.span);
        }
    }

    /// The type of `candidate`'s method, called on a value of type
    /// `receiver`: its `impl`'s type parameters and `This` given the types
    /// the receiver's type says. `None` if the method is wrong, having
    /// reported it.
    fn candidate_type(
        &mut self,
        candidate: Candidate,
        receiver: &Ty,
        span: Span,
    ) -> Option<Arc<FnTy>> {
        let function = self.method_type(candidate.source, span)?;
        self.specialize_method(candidate, receiver, span, &function)
    }

    /// Substitutes the receiver's type in a method's signature.
    pub(crate) fn specialize_method(
        &self,
        candidate: Candidate,
        receiver: &Ty,
        span: Span,
        function: &Arc<FnTy>,
    ) -> Option<Arc<FnTy>> {
        let info = &self.impls[candidate.index];
        let mut map = type_args(info, receiver, span);
        let this = this_type(receiver);
        map.insert(info.this.id().clone(), this.clone());
        if let Some(trait_def) = &info.trait_def
            && let Some(trait_info) = self.traits.get(trait_def.id())
        {
            map.insert(trait_info.this.id().clone(), this);
        }
        let function = substitute_fn(function, &map);
        match function {
            Ty::Function(function) => Some(function),
            _ => None,
        }
    }

    /// The value of method `name` of `object`, which `candidates`, most
    /// specific first, give, read at `span`: bound to the object, and
    /// found while the program runs if there is more than one.
    fn method_value(
        &mut self,
        object: &Operand,
        name: &str,
        candidates: &[Candidate],
        span: Span,
    ) -> Option<Typed> {
        self.method_value_typed(object, name, candidates, None, span)
    }

    /// The value of method `name` of `object`, as
    /// [`method_value`](Self::method_value) gives it, but of type `ty`, if
    /// it is given: the type of the trait's member a value of the object's
    /// type has.
    fn method_value_typed(
        &mut self,
        object: &Operand,
        name: &str,
        candidates: &[Candidate],
        ty: Option<Arc<FnTy>>,
        span: Span,
    ) -> Option<Typed> {
        let receiver = self.slot(object.node);
        let ty = match ty {
            Some(ty) => {
                // Each method must be checked, for its own errors.
                for candidate in candidates {
                    self.candidate_type(*candidate, &object.ty, span)?;
                }
                ty
            }
            None if candidates.len() == 1 => {
                self.candidate_type(candidates[0], &object.ty, span)?
            }
            None => self.dispatched_type(candidates, &object.ty, name, span)?,
        };
        if let [only] = candidates {
            let node = self.candidate_node(*only, receiver, span)?;
            return Some(Typed::new(node, Ty::Function(ty)));
        }
        // Found while the program runs: each candidate tested, most
        // specific first, and the last taking every value left.
        let mut tests = Vec::with_capacity(candidates.len());
        let mut arms = Vec::with_capacity(candidates.len());
        let mut guards = Vec::new();
        let mut dispatch_arms = Vec::with_capacity(candidates.len());
        for (position, candidate) in candidates.iter().enumerate() {
            let bounded = self.impls[candidate.index].bounded.clone();
            let test = if position + 1 == candidates.len() {
                ArmTest::Any
            } else {
                if self.report_indistinct(&object.ty, &bounded, span) {
                    return None;
                }
                match self.type_test(receiver, &bounded, span) {
                    Test::Any => ArmTest::Any,
                    Test::Kind(tests) => ArmTest::Kind(tests),
                    Test::Node(node) => {
                        let index =
                            u32::try_from(guards.len()).expect("fewer than 2 ** 32 methods");
                        guards.push(node);
                        ArmTest::Guard(index)
                    }
                }
            };
            let node = self.candidate_node(*candidate, receiver, span)?;
            tests.push(test);
            arms.push(node);
            dispatch_arms.push((bounded, node));
        }
        let scrutinee = self.load(receiver, span);
        let node = self.add(
            NodeKind::Match {
                scrutinee,
                tests,
                arms,
                guards,
            },
            span,
        );
        let (this_var, this_params) = self.this_params(candidates, name);
        if !this_params.is_empty() {
            let shown: Arc<str> = match &self.impls[candidates[0].index].trait_def {
                Some(def) => format!("{}.{}", shown_name(&def.name), name::display(name)).into(),
                None => name::display(name).into(),
            };
            self.dispatches.insert(
                span,
                Dispatch {
                    receiver,
                    arms: dispatch_arms,
                    this_params,
                    this_var,
                    this_ty: this_type(&object.ty),
                    shown,
                },
            );
        }
        Some(Typed::new(node, Ty::Function(ty)))
    }

    /// The parameters of the trait's member `name` whose types mention
    /// `This`, each with its type as the trait writes it, if `candidates`
    /// are all of one trait's `impl`s, and that trait's `This`.
    fn this_params(
        &self,
        candidates: &[Candidate],
        name: &str,
    ) -> (Option<DeclId>, Vec<(usize, Ty)>) {
        let Some(trait_def) = self.common_trait(candidates) else {
            return (None, Vec::new());
        };
        let info = &self.traits[trait_def.id()];
        let Some(ty) = info
            .members
            .iter()
            .find(|member| &*member.name == name)
            .and_then(|member| member.ty.clone())
        else {
            return (None, Vec::new());
        };
        let this = std::slice::from_ref(&info.this);
        let params = ty
            .params
            .iter()
            .enumerate()
            .filter(|(_, param)| crate::infer::mentions(&param.ty, this))
            .map(|(index, param)| (index, param.ty.clone()))
            .collect();
        (Some(info.this.id().clone()), params)
    }

    /// The trait every one of `candidates` comes from an `impl` of, if
    /// there is one.
    fn common_trait(&self, candidates: &[Candidate]) -> Option<Arc<TypeDef>> {
        let first = self.impls[candidates.first()?.index].trait_def.clone()?;
        candidates
            .iter()
            .all(|candidate| {
                self.impls[candidate.index]
                    .trait_def
                    .as_ref()
                    .is_some_and(|def| def.id() == first.id())
            })
            .then_some(first)
    }

    /// The type of a method found while the program runs among
    /// `candidates`, called on a value of type `receiver`: the trait's
    /// member's, if they all implement one trait, and otherwise the one
    /// type they all have. `None`, having reported it, if they differ.
    fn dispatched_type(
        &mut self,
        candidates: &[Candidate],
        receiver: &Ty,
        name: &str,
        span: Span,
    ) -> Option<Arc<FnTy>> {
        if let Some(trait_def) = self.common_trait(candidates) {
            let info = &self.traits[trait_def.id()];
            if let Some(ty) = info
                .members
                .iter()
                .find(|member| &*member.name == name)
                .and_then(|member| member.ty.clone())
            {
                let mut map = HashMap::new();
                map.insert(info.this.id().clone(), this_type(receiver));
                return match substitute_fn(&ty, &map) {
                    Ty::Function(function) => Some(function),
                    _ => None,
                };
            }
        }
        let mut types = Vec::with_capacity(candidates.len());
        for candidate in candidates {
            types.push(self.candidate_type(*candidate, receiver, span)?);
        }
        let first = types[0].clone();
        let same = types
            .iter()
            .all(|ty| Ty::Function(ty.clone()).same_as(&Ty::Function(first.clone())));
        if same {
            return Some(first);
        }
        let mut diagnostic = Diagnostic::error(
            format!("the methods {} this can have differ in type", quoted(name)),
            span,
        )
        .with_note(
            "which one is called is found while the program runs, so they must have one type",
        );
        for (candidate, ty) in candidates.iter().zip(&types) {
            let info = &self.impls[candidate.index];
            diagnostic = diagnostic.with_label(info.span, format!("this one is `{ty}`"));
        }
        self.report(diagnostic);
        None
    }

    /// The value of `candidate`'s method, bound to the value in `receiver`.
    fn candidate_node(
        &mut self,
        candidate: Candidate,
        receiver: SlotAt,
        span: Span,
    ) -> Option<NodeId> {
        self.method_ref(candidate.source, Some(receiver), span)
            .map(|(node, _)| node)
    }

    /// The call, at `span`, of a method found while the program runs,
    /// whose value `dispatch` describes, with arguments `args`: unless a
    /// parameter of type `This` is given a value of the type of the method
    /// found, it fails.
    pub(crate) fn checked_dispatch(
        &mut self,
        dispatch: Dispatch,
        args: &[Option<gcsl2_runtime::ir::SlotRef>],
        given: &[Option<SlotAt>],
        span: Span,
    ) -> NodeId {
        let mut tests = Vec::with_capacity(dispatch.arms.len());
        let mut arms = Vec::with_capacity(dispatch.arms.len());
        let mut guards = Vec::new();
        let count = dispatch.arms.len();
        let mut reported = false;
        for (position, (bounded, function)) in dispatch.arms.iter().enumerate() {
            // The checks of the arguments, all of which must hold: each
            // whose type mentions `This` must be of that type with the
            // type of the method found in its place.
            let mut checks: Vec<NodeId> = Vec::new();
            for (param, param_ty) in &dispatch.this_params {
                let (Some(Some(_)), Some(Some(slot))) = (args.get(*param), given.get(*param))
                else {
                    continue;
                };
                let at = |this: &Ty| {
                    let mut map = HashMap::new();
                    if let Some(var) = &dispatch.this_var {
                        map.insert(var.clone(), this.clone());
                    }
                    param_ty.substitute(&map)
                };
                let (wanted, given_ty) = (at(bounded), at(&dispatch.this_ty));
                // A type that only the items of a list tell apart cannot
                // be checked, which is reported once, for the call.
                let before = self.diagnostics.len();
                if self.report_indistinct(&given_ty, &wanted, span) {
                    let why = self.diagnostics.split_off(before);
                    if !reported {
                        reported = true;
                        let mut diagnostic = Diagnostic::error(
                            format!(
                                "`{}` cannot check what it is given while the program runs",
                                dispatch.shown
                            ),
                            span,
                        )
                        .with_note(format!(
                            "it takes `{param_ty}`, and the method it calls is found while the program runs, so the call must check that this is of the type of the value it is called on"
                        ));
                        if let Some(why) = why.first() {
                            diagnostic = diagnostic.with_note(why.message.clone());
                        }
                        self.report(diagnostic.with_help(
                            "call it on a value of one type, or give the member a parameter of type `This` alone",
                        ));
                    }
                    continue;
                }
                checks.push(match self.type_test(*slot, &wanted, span) {
                    Test::Any => continue,
                    Test::Kind(tests) => {
                        let value = self.load(*slot, span);
                        self.add(NodeKind::Is(tests, value), span)
                    }
                    Test::Node(node) => node,
                });
            }
            let arm = match checks.split_last() {
                None => *function,
                Some((last, rest)) => {
                    let condition = rest.iter().rev().fold(*last, |node, check| {
                        self.add(NodeKind::And(*check, node), span)
                    });
                    let fail = self.add(
                        NodeKind::Fail(gcsl2_runtime::ErrorKind::WrongThis {
                            method: dispatch.shown.clone(),
                            expected: bounded.to_string().into(),
                        }),
                        span,
                    );
                    self.add(
                        NodeKind::If {
                            condition,
                            branches: [*function, fail],
                        },
                        span,
                    )
                }
            };
            let test = if position + 1 == count {
                ArmTest::Any
            } else {
                match self.type_test(dispatch.receiver, bounded, span) {
                    Test::Any => ArmTest::Any,
                    Test::Kind(tests) => ArmTest::Kind(tests),
                    Test::Node(node) => {
                        let index =
                            u32::try_from(guards.len()).expect("fewer than 2 ** 32 methods");
                        guards.push(node);
                        ArmTest::Guard(index)
                    }
                }
            };
            tests.push(test);
            arms.push(arm);
        }
        let scrutinee = self.load(dispatch.receiver, span);
        self.add(
            NodeKind::Match {
                scrutinee,
                tests,
                arms,
                guards,
            },
            span,
        )
    }

    /// The method found while the program runs that a read of a method at
    /// `span` made, if its call must check its arguments.
    pub(crate) fn take_dispatch(&mut self, span: Span) -> Option<Dispatch> {
        self.dispatches.remove(&span)
    }

    /// Reports a read at `span` of a method found while the program runs
    /// whose call checks its arguments, which is not called there.
    pub(crate) fn report_uncalled_dispatch(&mut self, span: Span) {
        if let Some(dispatch) = self.dispatches.remove(&span) {
            self.report(
                Diagnostic::error(
                    format!("`{}` can only be called here", dispatch.shown),
                    span,
                )
                .with_note(
                    "it takes `This`, and the method it calls is found while the program runs, so the call checks what it is given",
                ),
            );
        }
    }

    /// Warns of each field the current block declares whose name is that
    /// of a method of `ty`, the type of the block's object: after a dot,
    /// the method wins.
    pub(crate) fn warn_fields_named_as_methods(&mut self, ty: &Ty) {
        if self.methods.is_empty() {
            return;
        }
        let fields = self.scopes.current().declared_fields();
        for (name, span) in fields {
            if !self.methods.contains_key(&name) {
                continue;
            }
            // A primitive can share the name of a method that exposes it.
            // The imported module's declaration remains directly named.
            if self.scopes.lookup(&name).is_some_and(|(binding, _)| {
                let binding = &self.scopes.bindings[binding.0];
                binding.name_span == span
                    && binding.def.is_some_and(|id| {
                        self.defs[id.0].provider == Some(crate::operation::Provider::Builtin)
                    })
            }) {
                continue;
            }
            if let Lookup::Found(_) = self.find_methods(ty, &name, &|_| true) {
                let shown = name::display(&name);
                self.report(
                    Diagnostic::warning(
                        format!("the field {} shares its name with a method", quoted(&name)),
                        span,
                    )
                    .with_note(format!(
                        "after a dot, the method wins: `x.{shown}` is the method, and `x[\"{shown}\"]` reads the field"
                    ))
                    .with_help("give the field another name"),
                );
            }
        }
    }

    // Interpolation.

    /// The text of `typed`, the value at `span` interpolated into a
    /// string: the value itself, if it is a built-in value whose text the
    /// language gives, or its `toString()`. `None`, having reported it, if
    /// its type does not implement `ToString`.
    pub(crate) fn text_of(
        &mut self,
        typed: Typed,
        expr: &gcsl2_syntax::ast::Expr,
        span: Span,
    ) -> Option<NodeId> {
        let node = typed.node?;
        if typed.ty == Ty::Never {
            return Some(node);
        }
        let Some(to_string) = self.prelude.to_string.clone() else {
            return Some(node);
        };
        let trait_ty = Ty::Named(Arc::new(NamedTy::new(to_string.clone(), Vec::new())));
        if !typed.ty.fits(&trait_ty) {
            let fix = if needs_parentheses(expr) {
                format!("({}).debugString()", expr.syntax().text())
            } else {
                format!("{}.debugString()", expr.syntax().text())
            };
            let diagnostic = Diagnostic::error("this value cannot be interpolated into a string", span)
                .with_primary_label(format!("this is {}", typed.ty.with_article()))
                .with_note("a value can be interpolated if its type implements `ToString`, as strings, numbers and booleans do")
                .with_possible_suggestion("to show its debug form, call `debugString()`", span, fix);
            self.report(self.blame(diagnostic, &[span]));
            return None;
        }
        let id = to_string.id();
        let lookup = self.find_methods(&typed.ty, "toString", &|info| {
            info.trait_def.as_ref().is_some_and(|def| def.id() == id)
        });
        let Lookup::Found(candidates) = lookup else {
            return Some(node);
        };
        // A built-in value's text is the language's.
        if candidates
            .iter()
            .all(|candidate| self.impls[candidate.index].prelude)
        {
            return Some(node);
        }
        let object = Operand {
            node,
            ty: typed.ty,
            span,
        };
        let callee = self.method_value(&object, "toString", &candidates, span)?;
        self.dispatches.remove(&span);
        let callee = callee.node?;
        Some(self.add(
            NodeKind::Call {
                callee,
                args: Vec::new(),
            },
            span,
        ))
    }
}

/// The types `info`'s type parameters take when it is given a value of
/// type `receiver`: those `receiver` says, and their bounds for the rest.
fn type_args(info: &ImplInfo, receiver: &Ty, span: Span) -> HashMap<DeclId, Ty> {
    let mut found: crate::infer::Found = HashMap::new();
    crate::infer::unify(&info.ty, receiver, &info.vars, &mut found, span);
    info.vars
        .iter()
        .map(|var| {
            let ty = found.get(var.id()).map_or_else(
                || var.bound(),
                |candidates| Ty::union(candidates.iter().map(|(ty, _)| ty.clone())),
            );
            (var.id().clone(), ty)
        })
        .collect()
}

/// The type `This` takes in a method called on a value of type
/// `receiver`: the receiver's type, widened as an inferred binding's is, so
/// that `3.max(5)` takes an `Int`, not only `3`.
fn this_type(receiver: &Ty) -> Ty {
    receiver.widen()
}

/// `function` with the type parameters in `map` replaced.
fn substitute_fn(function: &Arc<FnTy>, map: &HashMap<DeclId, Ty>) -> Ty {
    Ty::Function(function.clone()).substitute(map)
}

/// Whether a value of type `ty` can find its method by what it is while
/// the program runs, among `impl`s not visible where the call is: its
/// type is, or holds, a trait, a type parameter, an enum or `Any`.
fn found_by_value(ty: &Ty) -> bool {
    ty.members().iter().any(|member| match member {
        Ty::Any | Ty::Var(_) => true,
        Ty::Named(named) => named.def.is_trait() || matches!(named.def.kind, DefKind::Enum { .. }),
        _ => false,
    })
}

/// The members of `ty` a method is found for: those of a union, with
/// aliases, traits and type parameters taken as what they stand for.
fn receiver_members(ty: &Ty) -> Vec<Ty> {
    let mut found = Vec::new();
    let mut vars: Vec<DeclId> = Vec::new();
    let mut pending = vec![ty.clone()];
    while let Some(ty) = pending.pop() {
        for member in ty.members().iter() {
            match member {
                Ty::Var(var) => {
                    if !vars.contains(var.id()) {
                        vars.push(var.id().clone());
                        pending.push(var.bound());
                    }
                }
                Ty::Never | Ty::Error => {}
                other => {
                    if !found.contains(other) {
                        found.push(other.clone());
                    }
                }
            }
        }
    }
    found
}

/// Whether every member of `ty` is a distinct type, an enum or an enum's
/// member, whose values are told apart by their marks.
fn nominal(ty: &Ty) -> bool {
    let members = ty.members();
    !members.is_empty()
        && members
            .iter()
            .all(|member| matches!(member, Ty::Named(named) if !named.def.is_alias()))
}

/// Whether some value can be of both `a` and `b`. Objects are open, so two
/// object types share values unless a field both list cannot be of both
/// its types; two list types share the empty list.
pub(crate) fn may_overlap(a: &Ty, b: &Ty) -> bool {
    let (a_members, b_members) = (a.members(), b.members());
    a_members
        .iter()
        .any(|a| b_members.iter().any(|b| members_overlap(a, b)))
}

fn members_overlap(a: &Ty, b: &Ty) -> bool {
    if a.fits(b) || b.fits(a) {
        return true;
    }
    match (a, b) {
        (Ty::Var(var), other) | (other, Ty::Var(var)) => may_overlap(&var.bound(), other),
        // A marked value shares values only with a type it fits, or that
        // fits it.
        (Ty::Named(named), _) | (_, Ty::Named(named)) if !named.def.is_alias() => false,
        (Ty::Object(a), Ty::Object(b)) => a
            .fields()
            .iter()
            .all(|(name, a_ty)| b.lookup(name).is_none_or(|b_ty| may_overlap(a_ty, &b_ty))),
        (Ty::List(_) | Ty::Tuple(_), Ty::List(_) | Ty::Tuple(_)) => match (a, b) {
            (Ty::Tuple(a), Ty::Tuple(b)) => {
                a.len() == b.len() && a.iter().zip(b.iter()).all(|(a, b)| may_overlap(a, b))
            }
            _ => true,
        },
        (Ty::Function(_), Ty::Function(_)) => true,
        (Ty::Literal(a), Ty::Literal(b)) => a == b,
        _ => false,
    }
}

/// Whether `expr` needs parentheses before `.debugString()` is added to
/// it: whether it is not already an operand that a `.` can follow.
fn needs_parentheses(expr: &gcsl2_syntax::ast::Expr) -> bool {
    use gcsl2_syntax::ast::Expr as E;
    !matches!(
        expr,
        E::Name(_)
            | E::Field(_)
            | E::Call(_)
            | E::Index(_)
            | E::Paren(_)
            | E::List(_)
            | E::Literal(_)
            | E::String(_)
            | E::This(_)
            | E::Construct(_)
    )
}

/// `names`, joined for a sentence: `a`, `a and b`, `a, b and c`.
fn join_names(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}
