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

use std::borrow::Cow;
use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use gcsl2_diagnostics::{Diagnostic, Span, TextRange};
use gcsl2_runtime::ir::{ArmTest, BodyId, NodeId, NodeKind};
use gcsl2_syntax::ast::{
    FnDef, ImplDecl, MemberList, NameRef, Pattern, StaticValue, Stmt, TypeParamList,
};
use gcsl2_syntax::name;

use crate::block::{BindingId, BindingInfo};
use crate::expr::{Operand, quoted};
use crate::function::{DefId, Owner};
use crate::named::{TypeBinding, shown_name};
use crate::object::{Method, Receiver, Unfit};
use crate::test::Test;
use crate::ty::{
    DeclId, DefKind, FnTy, Head, Literal, NamedTy, Overlap, ParamTy, Role, TraitShape, TypeDef,
    TypeVar, Variance,
};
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
    /// A `default impl` block, which gives way: an ordinary `impl` is more
    /// specific wherever both apply.
    Default,
    /// The trait an enum is bounded by, for the whole enum: each member
    /// that has no `impl` of its own takes the trait's default methods
    /// from it. It is the least specific of the trait's `impl`s, and does
    /// not conflict with them.
    Defaults,
}

impl ImplKind {
    /// Whether it is written as a block, ordinary or `default`.
    pub(crate) fn is_written(self) -> bool {
        matches!(self, ImplKind::Written | ImplKind::Default)
    }
}

/// An `impl` block.
#[derive(Clone)]
pub(crate) struct ImplInfo {
    /// The trait it implements, if it implements one.
    pub(crate) trait_def: Option<Arc<TypeDef>>,
    /// The arguments it gives that trait, as in `impl<T> Iterable<T> for
    /// List<T>`, with its type parameters in them: one for each of the
    /// trait's type parameters.
    pub(crate) trait_args: Vec<Ty>,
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
    /// Replacing the parameters by their written bounds can leave a
    /// parameter inside another one's bound. For `Duo<T, U>` with
    /// `U: T`, a concrete `Duo<Int, Int>` fits only after binding T.
    fn covers(&self, member: &Ty) -> bool {
        let covered = member.fits(&self.bounded);
        if self.vars.is_empty() || (!covered && self.vars.len() == 1) || !self.bounded.holds_var() {
            return covered;
        }
        // An open Source<T> can admit an Int implementing Source<String>.
        // Verify the bound again once a concrete receiver fixes T.
        // A trait input can instead be supplied at the call. Its
        // argument isn't available in the receiver alone.
        if covered
            && (member.holds_var()
                || self
                    .vars
                    .iter()
                    .any(|var| !crate::infer::mentions(&self.ty, std::slice::from_ref(var))))
        {
            return true;
        }
        let args = type_args(self, member, self.span);
        self.vars
            .iter()
            .all(|var| args[var.id()].fits(&var.bound().substitute(&args)))
            && member.fits(&self.ty.substitute(&args))
    }

    /// Resolve a parameter's bound after the parameters it mentions,
    /// both in the checker and in the table used by runtime type tests.
    /// In `impl<U: T, T: Int> Source<T> for Duo<T, U>` this gives U the
    /// type selected for T, even when T has to be restricted to Int.
    fn head(&self) -> Head {
        let vars = if self.vars.len() < 2 || !self.vars.iter().any(|var| var.bound().holds_var()) {
            self.vars.clone()
        } else {
            let indices: HashMap<_, _> = self
                .vars
                .iter()
                .enumerate()
                .map(|(i, v)| (v.id(), i))
                .collect();
            let mut edges = vec![Vec::new(); self.vars.len()];
            for (i, var) in self.vars.iter().enumerate() {
                var.bound().any_var(|other| {
                    if let Some(&j) = indices.get(other.id()) {
                        edges[i].push(j);
                    }
                    false
                });
            }
            // Tarjan emits dependencies first. Keep declaration order
            // within a group of mutually recursive bounds.
            crate::strongly_connected(&edges)
                .into_iter()
                .flat_map(|mut group| {
                    group.sort_unstable();
                    group
                })
                .map(|index| self.vars[index].clone())
                .collect()
        };
        Head {
            vars,
            args: self.trait_args.clone(),
            ty: self.ty.clone(),
        }
    }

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

/// An index into the checker's `impl`s in declaration order. A trait's
/// meaning, generic heads and conflicts all need the same list.
struct TraitImpls(HashMap<DeclId, Vec<usize>>);

impl TraitImpls {
    fn new(impls: &[ImplInfo]) -> Self {
        let mut positions: HashMap<_, Vec<usize>> = HashMap::new();
        for (index, info) in impls.iter().enumerate() {
            if let Some(def) = &info.trait_def {
                positions.entry(def.id().clone()).or_default().push(index);
            }
        }
        Self(positions)
    }

    fn get(&self, id: &DeclId) -> &[usize] {
        self.0.get(id).map_or(&[], Vec::as_slice)
    }
}

/// Earlier `impl`s that can conflict with the next block. Comparisons
/// still run in declaration order, once per pair, even when two blocks
/// give several of the same methods.
#[derive(Default)]
struct ConflictIndex {
    by_declaration: HashMap<DeclId, Vec<usize>>,
    reaching: HashMap<DeclId, Vec<usize>>,
    others: Vec<usize>,
    by_member: HashMap<Arc<str>, Vec<usize>>,
}

impl ConflictIndex {
    fn insert(&mut self, index: usize, info: &ImplInfo, by_trait: &TraitImpls) -> Vec<usize> {
        let earlier = if let Some(id) = nominal_declaration(&info.bounded)
            && let Some(ids) = reached(&info.bounded)
        {
            // Two nominal types share values only if one reaches the
            // other's declaration. Also compare all non-nominal blocks.
            let found = merged(
                std::iter::once(&self.others)
                    .chain(ids.iter().filter_map(|id| self.by_declaration.get(id)))
                    .chain(self.reaching.get(id)),
            );
            self.by_declaration
                .entry(id.clone())
                .or_default()
                .push(index);
            for reached in ids {
                self.reaching.entry(reached).or_default().push(index);
            }
            found
        } else {
            self.others.push(index);
            // Any earlier type might overlap. But two blocks can only
            // conflict if they implement the same trait (even without
            // methods), or share a member name, including a static value.
            let mut found = info.trait_def.as_ref().map_or_else(Vec::new, |def| {
                let same = by_trait.get(def.id());
                same[..same.partition_point(|&i| i < index)].to_vec()
            });
            for (name, _, _) in info.member_names() {
                if let Some(indices) = self.by_member.get(name) {
                    found.extend_from_slice(indices);
                }
            }
            found.sort_unstable();
            found.dedup();
            found
        };
        for (name, _, _) in info.member_names() {
            self.by_member.entry(name.clone()).or_default().push(index);
        }
        earlier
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

#[cfg(test)]
thread_local! {
    /// Whether [`Checker::report_conflicts`] compares two `impl`s of the
    /// language's prelude, as a test does on this thread, to show that none
    /// conflict.
    pub(crate) static COMPARE_PRELUDE_IMPLS: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
}

/// Whether two `impl`s of the language's prelude are compared for
/// conflicts: only by a test.
fn compare_prelude_impls() -> bool {
    #[cfg(test)]
    return COMPARE_PRELUDE_IMPLS.get();
    #[cfg(not(test))]
    false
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
    /// A field, which every type the object can be names, whatever
    /// methods of that name its values have.
    Field,
    /// A field some of the types the object can be name, `named`, and a
    /// method the others, `lacking`, have: an error.
    Mixed { named: Ty, lacking: Ty },
    /// A method of the values of the type the object is, reached through
    /// the type: a member of a trait, or methods found.
    Through(Box<MemberKind>),
}

/// A method of every object, or of every iterable that makes an object,
/// read as what a call calls: the call works out its result's type from
/// the value it is called on. See `object.rs`.
pub(crate) struct ObjectCall {
    pub(crate) method: Method,
    /// The type of the value it is called on.
    pub(crate) receiver: Ty,
    /// For a method of every iterable, the type of its items.
    pub(crate) item: Option<Ty>,
}

/// Marks each type parameter in `ty` as a type of keys: an object type the
/// checker makes takes it as its key type.
fn mark_keyed(ty: &Ty) {
    for member in ty.test_members().iter() {
        if let Ty::Var(var) = member {
            var.set_keyed();
        }
    }
}

/// A method read through a type, as in `Version.major`, which a call gives
/// the value it is called on first: see [`Checker::call_through`].
pub(crate) struct Through {
    /// The type named, which the value it is called on is given.
    inner: Ty,
    /// For a generic type named without its arguments, the type with its
    /// parameters, and those parameters, which the value it is called on
    /// gives types.
    open: Option<(Ty, Vec<Arc<TypeVar>>)>,
    /// The method's name.
    name: Arc<str>,
    /// Where the method's name is written.
    name_ref: NameRef,
}

impl Through {
    /// How it is shown: `Version.major`.
    fn shown(&self) -> String {
        let inner = match &self.open {
            Some((generic, _)) => generic_name(generic),
            None => self.inner.to_string(),
        };
        format!("{inner}.{}", name::display(&self.name))
    }

    /// The trait named, if the type named is a trait.
    fn trait_named(&self) -> Option<&Arc<TypeDef>> {
        match &self.inner {
            Ty::Named(named) if named.def.is_trait() => Some(&named.def),
            _ => None,
        }
    }
}

/// `function`, a method's type on a value of type `receiver`, as it is
/// read through the type: taking that value first, as `this`.
pub(crate) fn with_receiver(function: &Arc<FnTy>, receiver: &Ty) -> Arc<FnTy> {
    let mut params = Vec::with_capacity(function.params.len() + 1);
    params.push(ParamTy {
        name: Some("this".into()),
        // A callable receiver is an ordinary value. The method can
        // capture it and never expects a hidden state for it.
        escaping: receiver.is_callback(),
        ..ParamTy::positional(receiver.clone())
    });
    params.extend(function.params.iter().cloned());
    // The wrapper's argument zero is the receiver. All dependencies on
    // a method argument, including those of a returned closure, shift.
    let mut throws = function.throws.clone();
    if let Some(dependencies) = &mut throws
        && (!dependencies.params.is_empty() || !dependencies.returned.is_empty())
    {
        let dependencies = Arc::make_mut(dependencies);
        for index in &mut dependencies.params {
            *index += 1;
        }
        for (_, index) in &mut dependencies.returned {
            *index += 1;
        }
    }
    Arc::new(FnTy {
        params,
        throws,
        ..(**function).clone()
    })
}

/// The name of `generic`, a generic type with its parameters, as it is
/// written without them: `List`.
fn generic_name(generic: &Ty) -> String {
    match generic {
        Ty::List(_) => "List".into(),
        Ty::Named(named) => shown_name(&named.def.name),
        other => other.to_string(),
    }
}

/// Which of the types a value can be name a field: see
/// [`Checker::member_kind`].
enum Naming {
    /// Every one names it.
    All,
    /// None names it.
    None,
    /// Those of `named` do, and those of `lacking` do not.
    Some { named: Ty, lacking: Ty },
}

/// Whether `object` is `{ [Any]: Any }`, the type of every object, which
/// the prelude names `Object`.
fn is_every_object(object: &crate::ty::ObjectTy) -> bool {
    object.fields().is_empty()
        && object.keyed_fields().is_empty()
        && object.spreads().is_empty()
        && matches!(object.rests(), [(Ty::Any, Ty::Any)])
}

/// The facts shared by all method lookups on one type. A plain field
/// read that doesn't collide with a method needs neither. The search
/// lives only as long as one lookup or listing in the current scope.
pub(crate) struct MethodReceiver<'a> {
    ty: &'a Ty,
    members: OnceCell<Vec<Ty>>,
    restrict: OnceCell<bool>,
}

impl<'a> MethodReceiver<'a> {
    pub(crate) fn new(ty: &'a Ty) -> Self {
        Self {
            ty,
            members: OnceCell::new(),
            restrict: OnceCell::new(),
        }
    }

    fn members(&self) -> &[Ty] {
        self.members.get_or_init(|| receiver_members(self.ty))
    }

    fn restrict_visibility(&self) -> bool {
        *self.restrict.get_or_init(|| !found_by_value(self.ty))
    }
}

/// Which receiver types name the field `name`, either directly or by
/// spreading a type parameter whose bound does. A type for other
/// fields, as in `{ [String]: Int }`, names none. A distinct type or an
/// enum's member names what its payload names, and a type parameter what
/// its bound names.
fn naming(receiver: &MethodReceiver<'_>, name: &str) -> Naming {
    let members = receiver.members();
    if members
        .iter()
        .all(|member| matches!(member, Ty::Literal(_)))
    {
        return Naming::None;
    }
    // A union of ordinary records usually has this field everywhere or
    // nowhere. Avoid constructing both halves unless a field is mixed.
    if let Some(Ty::Object(first)) = members.first()
        && first.spreads().is_empty()
    {
        let present = first.field(name).is_some();
        if members[1..].iter().all(|member| {
            matches!(member, Ty::Object(row) if row.spreads().is_empty() && row.field(name).is_some() == present)
        }) {
            return if present { Naming::All } else { Naming::None };
        }
    }
    let mut named: Vec<Ty> = Vec::new();
    let mut lacking: Vec<Ty> = Vec::new();
    for member in members {
        let operational = member.operational();
        let names = |each: &Ty| matches!(each, Ty::Object(object) if object.lookup(name).is_some());
        let members = operational.members();
        let parts: Vec<&Ty> = members
            .iter()
            .filter(|each| !matches!(each, Ty::Error | Ty::Never))
            .collect();
        if parts.is_empty() {
            continue;
        }
        if parts.iter().all(|each| names(each)) {
            named.push(member.clone());
        } else if parts.iter().any(|each| names(each)) {
            for part in parts {
                if names(part) {
                    named.push(part.clone());
                } else {
                    lacking.push(part.clone());
                }
            }
        } else {
            lacking.push(member.clone());
        }
    }
    match (named.is_empty(), lacking.is_empty()) {
        (true, _) => Naming::None,
        (false, true) => Naming::All,
        (false, false) => Naming::Some {
            named: Ty::union(named),
            lacking: Ty::union(lacking),
        },
    }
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

/// A method read as what a call calls, whose `impl`s are an overload set,
/// as `d.multiply` with `Multiply<Int, Duration>` and `Multiply<Duration,
/// Duration>` for `Duration`: the call chooses among them by its
/// arguments. See [`Checker::call_overload`].
pub(crate) struct Overload {
    object: Operand,
    name: Arc<str>,
    candidates: Vec<Candidate>,
    /// The type of the trait's member the object's type has, if the
    /// object's type is the trait, or is bounded by it: the call's type.
    ty: Option<Arc<FnTy>>,
}

/// An overload set's candidates by the type of value they are for, each
/// group as places among them, and each candidate's type on the object.
type OverloadTypes = (Vec<Vec<usize>>, Vec<Arc<FnTy>>);

/// An overload set at its call: the method's object and name, its
/// candidates, and each one's type on the object.
#[derive(Clone, Copy)]
struct OverloadSet<'a> {
    object: &'a Operand,
    name: &'a str,
    candidates: &'a [Candidate],
    types: &'a [Arc<FnTy>],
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
    /// `Property<P>`, the type of a property's declaration as a value.
    pub(crate) property: Option<Arc<TypeDef>>,
    /// The members of `Error` for the language's own failures, by name.
    pub(crate) members: std::collections::HashMap<&'static str, Arc<TypeDef>>,
    /// The traits behind the language's operations, by name: see
    /// [`BEHAVIORS`].
    pub(crate) behaviors: std::collections::HashMap<&'static str, Arc<TypeDef>>,
    /// The function a `for` over an iterator pulls each item with, which
    /// gives the item and the rest.
    pub(crate) pull_next: Option<DefId>,
    /// The ordered function a `for` over a stream pulls each item with.
    pub(crate) pull_stream: Option<DefId>,
    /// The function a spread of an iterable into a list makes the list of
    /// its items with.
    pub(crate) collect_items: Option<DefId>,
    /// The function `==` gives a value's `equalBy()` with.
    pub(crate) equal_by_of: Option<DefId>,
    /// The function a debug form gives a value's own `debugString()` with.
    pub(crate) debug_string_of: Option<DefId>,
    /// Private constructors for a checked literal and an interpolated pattern.
    pub(crate) regex_literal: Option<DefId>,
    pub(crate) regex_interpolated: Option<DefId>,
    pub(crate) regex_escape: Option<DefId>,
}

/// The prelude's traits that the language's operations go through, where
/// its own rules for the built-in types do not apply.
pub(crate) const BEHAVIORS: [&str; 18] = [
    "Equatable",
    "Comparable",
    "Add",
    "Subtract",
    "Multiply",
    "Divide",
    "FloorDivide",
    "Remainder",
    "Power",
    "And",
    "Or",
    "Negate",
    "Not",
    "Contains",
    "Index",
    "Iterable",
    "Iterator",
    "Stream",
];

impl Checker<'_> {
    // Traits.

    /// Declares the trait `def` declares, whose members `list` holds: its
    /// `This`, and a definition for each default method, in the current
    /// block. Its members' types are worked out by
    /// [`resolve_trait`](Self::resolve_trait), once every type of the
    /// block is declared.
    pub(crate) fn declare_trait(&mut self, def: &Arc<TypeDef>, list: &MemberList, span: Span) {
        let this = self.type_var_at(span, Role::TraitThis, "This");
        // The trait given its own parameters: `Iterable<Item>`.
        let args = def
            .params
            .iter()
            .map(|param| Ty::Var(param.clone()))
            .collect();
        this.set_bound(Ty::Named(Arc::new(NamedTy::new(def.clone(), args))));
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
    /// which [`declare_trait`](Self::declare_trait) declared, and the
    /// bounds of its type parameters, which `params` declares.
    pub(crate) fn resolve_trait(&mut self, def: &TypeDef, params: Option<&TypeParamList>) {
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
        self.declare_type_params(&def.params, params);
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
            let escaping =
                param.escaping().is_some() || (ty.is_callback() && param.rest().is_some());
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
            thunk: false,
        })
    }

    /// The trait a name in an `impl`'s trait position stands for: a trait,
    /// or an enum whose bound is one, which means that trait.
    fn trait_of(&self, ty: &Ty) -> Option<Arc<NamedTy>> {
        let Ty::Named(named) = ty else {
            return None;
        };
        if named.def.is_trait() {
            return Some(named.clone());
        }
        self.enum_traits.get(named.def.id()).cloned()
    }

    /// Records that `family`, an enum, is bounded by `bound`: each
    /// member must implement it, and one with no `impl` of its own takes
    /// its default methods.
    pub(crate) fn bound_enum_by_trait(
        &mut self,
        family: &Arc<TypeDef>,
        bound: Arc<NamedTy>,
        span: Span,
    ) {
        self.enum_traits.insert(family.id().clone(), bound.clone());
        let ty = Ty::Named(Arc::new(NamedTy::new(family.clone(), Vec::new())));
        let this = self.type_var_at(span, Role::BoundThis, "This");
        this.set_bound(ty.clone());
        self.impls.push(ImplInfo {
            trait_def: Some(bound.def.clone()),
            trait_args: bound.args.clone(),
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
                    let at = param_name_span(&var, span);
                    let binding = if static_value {
                        TypeBinding::StaticParameter
                    } else {
                        TypeBinding::Plain(Ty::Var(var))
                    };
                    self.declare_type_binding(name, at, binding);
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
                let (this, span, params) = {
                    let info = &self.traits[&id];
                    (info.this.clone(), info.span, info.def.params.clone())
                };
                for param in params {
                    let name = param.name.clone();
                    let at = param_name_span(&param, span);
                    self.declare_type_binding(name, at, TypeBinding::Plain(Ty::Var(param)));
                }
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
        let kind = match decl.default_token() {
            Some(word) if decl.trait_ty().is_none() => {
                // The word and the space after it, up to `impl`.
                let keyword = std::iter::successors(word.next_token(), |token| token.next_token())
                    .find(|token| token.text() == "impl")
                    .map_or(word.text_range().end(), |token| token.text_range().start());
                let removed = TextRange::new(word.text_range().start(), keyword);
                self.report(
                    Diagnostic::error(
                        "a `default impl` implements a trait",
                        Span::new(self.file, word.text_range()),
                    )
                    .with_note(
                        "it gives way to an ordinary `impl` of its trait; methods of a type alone go in `impl Type { … }`",
                    )
                    .with_suggestion("remove `default`", Span::new(self.file, removed), ""),
                );
                return;
            }
            Some(_) => ImplKind::Default,
            None => ImplKind::Written,
        };
        let start = decl.syntax().text_range().start();
        let header = TextRange::new(start, self_ty_syntax.syntax().text_range().end());
        let span = Span::new(self.file, header);
        let vars = self.type_vars(decl.type_params().as_ref());
        self.scopes.push();
        self.declare_type_params(&vars, decl.type_params().as_ref());
        let mut trait_args = Vec::new();
        let trait_def = match decl.trait_ty() {
            Some(written) => {
                let Some(ty) = self.type_expr(&written, true) else {
                    self.scopes.scopes.pop();
                    return;
                };
                match self.trait_of(&ty) {
                    Some(bound) => {
                        trait_args = bound.args.clone();
                        Some(bound.def.clone())
                    }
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
        // A value's debug form, and what `==` compares it by, are found by
        // its type while the program runs, wherever it is, so only a type
        // its values carry has its own.
        let by_mark = trait_def.as_ref().and_then(|trait_def| {
            let debug = self.prelude.debug.as_ref();
            let equatable = self.prelude.behaviors.get("Equatable");
            if debug.is_some_and(|def| def.id() == trait_def.id()) {
                Some(("Debug", "a value's debug form"))
            } else if equatable.is_some_and(|def| def.id() == trait_def.id()) {
                Some(("Equatable", "what `==` compares a value by"))
            } else {
                None
            }
        });
        if !self.in_prelude
            && let Some((name, what)) = by_mark
            && !nominal(&ty)
        {
            self.report(
                Diagnostic::error(
                    format!("`{name}` is for a distinct type or an enum's member"),
                    span,
                )
                .with_note(format!(
                    "{what} is chosen by the type it carries while the program runs, and the values of `{ty}` carry no type of their own"
                ))
                .with_help("make the type distinct, as in `type Size = distinct { … }`"),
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
        // Or where a type named in its trait's arguments is, as `impl
        // Multiply<Duration, Duration> for Int` beside `Duration`.
        let own_argument = trait_args
            .iter()
            .any(|arg| matches!(arg, Ty::Named(named) if declared_here(&named.def)));
        let global = self.in_prelude
            || unit.is_none()
            || own_type
            || own_argument
            || trait_def.as_ref().is_some_and(declared_here);
        self.impls.push(ImplInfo {
            trait_def,
            trait_args,
            ty,
            bounded,
            vars,
            this,
            methods: Vec::new(),
            statics: Vec::new(),
            span,
            syntax: Some(crate::Place::new(self.file, decl.syntax())),
            kind,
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
        self.check_pending_escaping(0);
        let by_trait = TraitImpls::new(&self.impls);
        // In the order they are declared, so that what is reported does not
        // depend on a map's order. Which trait of a cycle of them is
        // reported depends on it.
        let ids = self.trait_order.clone();
        for id in &ids {
            let types = by_trait
                .get(id)
                .iter()
                .map(|&index| self.impls[index].bounded.clone());
            let def = self.traits[id].def.clone();
            def.set_target(Ty::written_union(types));
        }
        self.shape_generic_traits(&ids, &by_trait);
        for id in &ids {
            let def = self.traits[id].def.clone();
            if crate::named::unguarded(&def) {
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
            self.report_conflicts(&by_trait);
            self.index_methods();
            self.report_statics_named_as_methods();
            self.warn_methods_hidden_by_fields();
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

    /// Gives each trait among `ids` that has type parameters its shape:
    /// how its members use each parameter, and its `impl`s, from which the
    /// meaning of each use of it is worked out. A trait's members can name
    /// another trait with type parameters, or itself, so how each is used
    /// is found for every trait together, by a fixed point: each use only
    /// grows, and there are two ways to use each parameter.
    fn shape_generic_traits(&mut self, ids: &[DeclId], by_trait: &TraitImpls) {
        let generic: Vec<DeclId> = ids
            .iter()
            .filter(|id| !self.traits[*id].def.params.is_empty())
            .cloned()
            .collect();
        if generic.is_empty() {
            return;
        }
        let mut table: HashMap<DeclId, Vec<Variance>> = generic
            .iter()
            .map(|id| {
                let count = self.traits[id].def.params.len();
                (id.clone(), vec![Variance::default(); count])
            })
            .collect();
        loop {
            let mut changed = false;
            for id in &generic {
                let info = &self.traits[id];
                let mut found = vec![Variance::default(); info.def.params.len()];
                for member in &info.members {
                    let Some(function) = &member.ty else { continue };
                    for param in &function.params {
                        uses_in(&param.ty, &info.def.params, TAKEN, &table, &mut found, 0);
                    }
                    uses_in(
                        &function.result,
                        &info.def.params,
                        GIVEN,
                        &table,
                        &mut found,
                        0,
                    );
                }
                if table[id] != found {
                    changed = true;
                    table.insert(id.clone(), found);
                }
            }
            if !changed {
                break;
            }
        }
        for id in &generic {
            let def = self.traits[id].def.clone();
            // An `impl` whose type refers back to its trait with arguments
            // that grow would make its meaning unfold without end.
            for &index in by_trait.get(id) {
                let info = &self.impls[index];
                if info.broken {
                    continue;
                }
                let Some(growing) = crate::named::growing_head(&info.ty, &def, &info.vars) else {
                    continue;
                };
                let span = info.span;
                let name = shown_name(&def.name);
                self.report(
                    Diagnostic::error(
                        format!("this `impl` of `{name}` is for a type that refers to `{name}` without end"),
                        span,
                    )
                    .with_note(format!(
                        "`{growing}` refers back to `{name}` with an argument made from this `impl`'s type parameters, so each step into it would be a new type"
                    ))
                    .with_note(
                        "an argument that refers back must be one of the `impl`'s type parameters, unchanged, or a type that holds none of them",
                    ),
                );
                self.impls[index].broken = true;
            }
            let heads = by_trait
                .get(id)
                .iter()
                .map(|&index| &self.impls[index])
                .filter(|info| info.trait_args.len() == def.params.len() && !info.broken)
                .map(ImplInfo::head)
                .collect();
            let variance = table.remove(id).expect("each is in the table");
            def.set_shape(TraitShape { heads, variance });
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

    /// Reports each static member of a type whose name is that of a method
    /// its values have: a type's static members and its methods share one
    /// set of names, since both are reached through the type. A method
    /// written in an `impl` for the same type is reported by
    /// [`report_conflicts`](Self::report_conflicts). Extensions in
    /// different directories clash only where both are in scope.
    fn report_statics_named_as_methods(&mut self) {
        let mut found: Vec<(Arc<str>, Span, Ty, Span, &str)> = Vec::new();
        for info in self.impls.iter().filter(|info| !info.broken) {
            for (name, span, is_static) in info.member_names() {
                if !is_static {
                    continue;
                }
                let Some(candidates) = self.methods.get(name) else {
                    continue;
                };
                let clash = candidates.iter().find(|candidate| {
                    let other = &self.impls[candidate.index];
                    let written = other
                        .methods
                        .iter()
                        .any(|method| method.source == candidate.source);
                    !other.broken
                        && (info.global || other.global || info.unit == other.unit)
                        && info.bounded.fits(&other.bounded)
                        && !(written && other.bounded.same_as(&info.bounded))
                });
                let Some(candidate) = clash else {
                    continue;
                };
                let other = &self.impls[candidate.index];
                let (at, label) = other
                    .methods
                    .iter()
                    .find(|method| method.source == candidate.source)
                    .map_or(
                        (other.span, "this `impl` gives its trait's default of it"),
                        |method| (method.span, "the method is here"),
                    );
                found.push((name.clone(), span, info.ty.clone(), at, label));
            }
        }
        for (name, span, ty, at, label) in found {
            self.report(
                Diagnostic::error(
                    format!(
                        "{} is both a static member of `{ty}` and a method its values have",
                        quoted(&name)
                    ),
                    span,
                )
                .with_label(at, label)
                .with_note("a type's static members and its methods share one set of names, since both are reached through the type"),
            );
        }
    }

    /// Warns of each method of an `impl` without a trait that a field
    /// hides on every value of its type, as `fn keys` in `impl Row` with
    /// `type Row = { keys: Int }`: after a dot, the field wins, so it is
    /// reached only through its type.
    fn warn_methods_hidden_by_fields(&mut self) {
        let mut found: Vec<(Arc<str>, Span, Ty)> = Vec::new();
        for info in self.impls.iter() {
            if info.prelude || info.broken || info.trait_def.is_some() || !info.kind.is_written() {
                continue;
            }
            let receiver = MethodReceiver::new(&info.bounded);
            for method in info.methods.iter().filter(|method| !method.is_static) {
                if let Naming::All = naming(&receiver, &method.name) {
                    found.push((method.name.clone(), method.span, info.ty.clone()));
                }
            }
        }
        for (name, span, ty) in found {
            let shown = name::display(&name);
            self.report(
                Diagnostic::warning(
                    format!(
                        "every value of `{ty}` has a field {}, which hides this method after a dot",
                        quoted(&name)
                    ),
                    span,
                )
                .with_note("after a dot, a field wins over a method of the same name")
                .with_help(format!(
                    "call it through its type, as in `{ty}.{shown}(value)`"
                )),
            );
        }
    }

    /// Warns, at `span`, where the member `member` of `family`, an enum
    /// bounded by a trait, is declared or made, of each field its type,
    /// `payload`, has with the name of one of the trait's members: after a
    /// dot, the field hides the method.
    pub(crate) fn warn_fields_hiding_trait_members(
        &mut self,
        family: &Arc<TypeDef>,
        member: &str,
        payload: &Ty,
        span: Span,
    ) {
        let Some(bound) = self.enum_traits.get(family.id()) else {
            return;
        };
        let names: Vec<Arc<str>> = self.traits[bound.def.id()]
            .members
            .iter()
            .map(|member| member.name.clone())
            .collect();
        let family_shown = shown_name(&family.name);
        let receiver = MethodReceiver::new(payload);
        for name in names {
            if let Naming::All = naming(&receiver, &name) {
                let once = self
                    .prelude
                    .error
                    .as_ref()
                    .filter(|error| error.id() == family.id())
                    .map(|_| crate::reports::Once::HiddenErrorMethod(member.into(), name.clone()));
                self.diagnostics.record(
                    Diagnostic::warning(
                        format!(
                            "the field {} of `{member}` hides `{family_shown}`'s method {} after a dot",
                            quoted(&name),
                            quoted(&name)
                        ),
                        span,
                    )
                    .with_note("after a dot, a field wins over a method of the same name")
                    .with_help(format!(
                        "`{family_shown}.{}(value)` calls the method",
                        name::display(&name)
                    )),
                    self.checking_definition(),
                    once,
                );
            }
        }
    }

    /// Reports `impl`s of one trait that both apply to some value, and
    /// methods of one name in `impl` blocks of types that share values,
    /// neither more specific than the other.
    fn report_conflicts(&mut self, by_trait: &TraitImpls) {
        let mut index = ConflictIndex::default();
        for later in 0..self.impls.len() {
            for earlier in index.insert(later, &self.impls[later], by_trait) {
                let (a, b) = (&self.impls[earlier], &self.impls[later]);
                // Two of the language's prelude are the same in every
                // program, and do not conflict: a test compares them
                // (`the_prelude_s_impls_do_not_conflict`). Not comparing
                // them keeps what a process pays for its prelude from
                // growing with the square of its `impl`s.
                if a.prelude && b.prelude && !compare_prelude_impls() {
                    continue;
                }
                if !a.kind.is_written() || !b.kind.is_written() {
                    continue;
                }
                // Only `impl`s of one trait, or two without one, can
                // conflict, and static members clash with any of one type:
                // other pairs are not compared at all.
                let same_trait = match (&a.trait_def, &b.trait_def) {
                    (Some(x), Some(y)) => x.id() == y.id(),
                    (None, None) => true,
                    _ => false,
                };
                if !same_trait && !a.has_statics() && !b.has_statics() {
                    continue;
                }
                // An unresolved receiver fits every type during recovery.
                // It isn't evidence of a conflict with each prelude impl.
                if matches!(a.bounded.unfold(), Ty::Error)
                    || matches!(b.bounded.unfold(), Ty::Error)
                {
                    continue;
                }
                if !may_overlap(&a.bounded, &b.bounded) {
                    continue;
                }
                // An ordinary `impl` and a default one never conflict: the
                // ordinary one wins where both apply. Two default ones
                // must have an ordinary one wherever both apply.
                if a.kind != b.kind {
                    continue;
                }
                if a.kind == ImplKind::Default {
                    self.report_overlapping_defaults(earlier, later, by_trait);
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
                    (Some(x), Some(y))
                        if x.id() == y.id() && !nested && inputs_overlap(a, b, &x.variance()) =>
                    {
                        let name = shown_name(&x.name);
                        // Arguments that differ only where the trait gives
                        // them out: no use chooses by those.
                        let outputs: Vec<String> = x
                            .params
                            .iter()
                            .zip(x.variance())
                            .zip(a.trait_args.iter().zip(&b.trait_args))
                            .filter(|((_, variance), (mine, theirs))| {
                                !variance.is_input() && !mine.same_as(theirs)
                            })
                            .map(|((param, _), _)| quoted(&param.name))
                            .collect();
                        let mut diagnostic = Diagnostic::error(
                            format!("two `impl`s of `{name}` apply to some of the same values"),
                            b_span,
                        );
                        if !outputs.is_empty() {
                            diagnostic = diagnostic.with_note(format!(
                                "`{name}`'s members only give {} out, so no use of `{name}` chooses by {}: a type has one `impl` of it",
                                join_names(&outputs),
                                if outputs.len() == 1 { "it" } else { "them" },
                            ));
                        }
                        let diagnostic = diagnostic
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

    /// Reports `later`, a `default impl`, if it and `earlier`, another, are
    /// of one trait, can be chosen by the same use, and apply to values no
    /// ordinary `impl` of the trait covers: such a value would have two
    /// methods for each member, neither more specific. The values both
    /// apply to are worked out by [`meet`]; where it cannot say what they
    /// are, no ordinary `impl` is taken to cover them.
    fn report_overlapping_defaults(&mut self, earlier: usize, later: usize, by_trait: &TraitImpls) {
        let (a, b) = (&self.impls[earlier], &self.impls[later]);
        let (Some(x), Some(y)) = (&a.trait_def, &b.trait_def) else {
            return;
        };
        if x.id() != y.id() || !inputs_overlap_at_all(a, b, &x.variance()) {
            return;
        }
        let both = meet(&a.bounded, &b.bounded);
        let covering: Vec<Ty> = by_trait
            .get(x.id())
            .iter()
            .map(|&index| &self.impls[index])
            .filter(|info| {
                info.kind == ImplKind::Written
                    && !info.broken
                    && inputs_overlap_at_all(info, a, &x.variance())
                    && inputs_overlap_at_all(info, b, &x.variance())
            })
            .map(|info| info.bounded.clone())
            .collect();
        if let Some(both) = &both
            && !covering.is_empty()
            && both.fits(&Ty::union(covering))
        {
            return;
        }
        let name = shown_name(&x.name);
        let note = match &both {
            Some(both) => {
                format!("both apply to `{both}`, and no ordinary `impl` of `{name}` covers it")
            }
            None => format!(
                "`{}` and `{}` share values, and no ordinary `impl` of `{name}` is known to cover them",
                a.ty, b.ty
            ),
        };
        let diagnostic = Diagnostic::error(
            format!("two `default impl`s of `{name}` apply to some of the same values"),
            b.span,
        )
        .with_label(a.span, "the other `default impl`")
        .with_note(note)
        .with_note(
            "an ordinary `impl` wins over a default one, so two default ones can overlap only where an ordinary one covers every value both apply to",
        );
        self.report(diagnostic);
        self.impls[later].broken = true;
    }

    /// The first method, if any, of the trait `family`, an enum, is bounded
    /// by, that has no default.
    pub(crate) fn required_without_default(&self, family: &TypeDef) -> Option<Arc<str>> {
        let bound = self.enum_traits.get(family.id())?;
        self.traits[bound.def.id()]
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
                Some(bound) if decl.trait_members().is_some() => bound.def.id(),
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
        let Some(bound) = self.enum_traits.get(family.id()).cloned() else {
            return;
        };
        let ty = Ty::Named(Arc::new(NamedTy::new(member.clone(), Vec::new())));
        self.warn_fields_hiding_trait_members(family, &shown_name(&member.name), &ty, span);
        let members = &self.traits[bound.def.id()].members;
        if members.iter().all(|member| member.default.is_some()) {
            return;
        }
        let variance = bound.def.variance();
        let implemented = self.impls.iter().any(|info| {
            info.kind.is_written()
                && info
                    .trait_def
                    .as_ref()
                    .is_some_and(|def| def.id() == bound.def.id())
                && receiver_for_use(info, &bound.args, &variance)
                    .is_some_and(|receiver| ty.fits(&receiver))
        });
        if implemented {
            return;
        }
        let shown = shown_name(&member.name);
        let family_shown = shown_name(&family.name);
        // Only build the proposed stubs on an error. The implementation
        // is written outside the trait, so use its actual type arguments.
        let args = bound
            .def
            .params
            .iter()
            .zip(&bound.args)
            .map(|(param, arg)| (param.id().clone(), arg.clone()))
            .collect::<HashMap<_, _>>();
        let required = members.iter().filter(|member| member.default.is_none());
        let names: Vec<String> = required
            .clone()
            .map(|member| quoted(&member.name))
            .collect();
        let stubs: String = required
            .map(|member| {
                let signature = if !args.is_empty()
                    && let Some(ty) = &member.ty
                {
                    format!(
                        "fn {}{}",
                        name::display(&member.name),
                        substitute_fn(ty, &args)
                    )
                } else {
                    self.fn_def(&member.syntax).syntax().text().to_string()
                };
                format!("    {signature} {{\n    }}\n")
            })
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
        // The check may have waited for the other files' implementations.
        // The current file can even be the prelude at that point.
        let token = self
            .root(span.file)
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
        self.check_fixed_params(index, &trait_def, decl);
        self.check_conformance(index, &trait_def, &methods);
    }

    /// Reports each type parameter of `impl` block `index`, of
    /// `trait_def`, written as `decl`, that neither its type nor an
    /// argument a use of the trait chooses fixes: in `impl<T> Iterable<T>
    /// for Foo`, nothing says what `T` is, since `Iterable` gives its
    /// argument out.
    fn check_fixed_params(&mut self, index: usize, trait_def: &Arc<TypeDef>, decl: &ImplDecl) {
        if trait_def.params.is_empty() {
            return;
        }
        let variance = trait_def.variance();
        let info = &self.impls[index];
        let inputs: Vec<&Ty> = info
            .trait_args
            .iter()
            .zip(&variance)
            .filter(|(_, variance)| variance.is_input())
            .map(|(arg, _)| arg)
            .collect();
        let loose: Vec<Arc<TypeVar>> = info
            .vars
            .iter()
            .filter(|var| {
                let one = std::slice::from_ref(*var);
                !crate::infer::mentions(&info.ty, one)
                    && !inputs.iter().any(|arg| crate::infer::mentions(arg, one))
            })
            .cloned()
            .collect();
        let trait_name = shown_name(&trait_def.name);
        for var in loose {
            let span = decl
                .type_params()
                .iter()
                .flat_map(|list| list.params())
                .find(|param| {
                    param.name().and_then(|name| name.text()).as_deref() == Some(&*var.name)
                })
                .map_or(self.impls[index].span, |param| self.span(param.syntax()));
            self.report(
                Diagnostic::error(
                    format!(
                        "nothing fixes the `impl`'s type parameter {}",
                        quoted(&var.name)
                    ),
                    span,
                )
                .with_note(format!(
                    "a type parameter of an `impl` of `{trait_name}` must be in the type it is for, or in an argument of `{trait_name}` that its members take in, which a use chooses"
                )),
            );
        }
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
            // The trait's `This` is this `impl`'s, and its parameters are
            // what this `impl` gives them.
            let mut map: HashMap<DeclId, Ty> = HashMap::new();
            map.insert(trait_this.id().clone(), Ty::Var(impl_this.clone()));
            for (param, arg) in trait_def.params.iter().zip(&self.impls[index].trait_args) {
                map.insert(param.id().clone(), arg.clone());
            }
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
        self.find_methods_on(&MethodReceiver::new(ty), name, allowed)
    }

    pub(crate) fn find_methods_on(
        &self,
        receiver: &MethodReceiver<'_>,
        name: &str,
        allowed: &dyn Fn(&ImplInfo) -> bool,
    ) -> Lookup {
        let (Some(all), Some(index)) = (self.methods.get(name), self.method_index.get(name)) else {
            return Lookup::None;
        };
        let restrict = receiver.restrict_visibility();
        let passes = |place: &usize| {
            let info = &self.impls[all[*place].index];
            !info.broken && (!restrict || self.visible(info)) && allowed(info)
        };
        let mut chosen: Vec<Candidate> = Vec::new();
        let mut lacking: Vec<Ty> = Vec::new();
        let mut any = false;
        let mut covering = Vec::new();
        let members = receiver.members();
        for (at, member) in members.iter().enumerate() {
            // Only the `impl`s whose types the member can fit, as far as
            // their declarations tell.
            let places: Cow<'_, [usize]> = match reached(member) {
                Some(ids) if ids.is_empty() => Cow::Borrowed(&index.others),
                Some(ids) => Cow::Owned(merged(
                    std::iter::once(&index.others)
                        .chain(ids.iter().filter_map(|id| index.by_declaration.get(id))),
                )),
                None => Cow::Owned((0..all.len()).collect()),
            };
            covering.clear();
            covering.extend(
                places
                    .iter()
                    .filter(|place| passes(place))
                    .map(|place| all[*place])
                    .filter(|candidate| self.impls[candidate.index].covers(member)),
            );
            let inside: Vec<Candidate> = match member {
                Ty::Named(named) if matches!(named.def.kind, DefKind::Enum { .. }) => merged(
                    std::iter::once(&index.fitting_any).chain(index.fitting.get(named.def.id())),
                )
                .iter()
                .filter(|place| passes(place))
                .map(|place| all[*place])
                .filter(|candidate| {
                    let bounded = &self.impls[candidate.index].bounded;
                    bounded.fits(member) && !member.fits(bounded)
                })
                .collect(),
                _ => Vec::new(),
            };
            if covering.len() > 1 {
                covering = match self.most_specific(&covering) {
                    Err((a, b)) => return Lookup::Ambiguous(member.clone(), a, b),
                    Ok(best) => best,
                };
            }
            // Most names queried for completion don't match any member.
            // Only collect the missing prefix once a match needs it.
            let covered =
                !covering.is_empty() || (!inside.is_empty() && self.enum_has_method(member, name));
            if covered && !any {
                lacking.extend_from_slice(&members[..at]);
                any = true;
            } else if !covered && any {
                lacking.push(member.clone());
            }
            chosen.extend_from_slice(&covering);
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
        self.enum_traits.get(named.def.id()).is_some_and(|bound| {
            self.traits[bound.def.id()]
                .members
                .iter()
                .any(|member| &*member.name == name)
        })
    }

    /// The most specific of `candidates`, which all apply to one value:
    /// none if there are none, and the two that are equally specific if
    /// there is not one. Several are the most specific when they are an
    /// overload set, which a call chooses among by its arguments: see
    /// [`is_overload`](Self::is_overload).
    fn most_specific(
        &self,
        candidates: &[Candidate],
    ) -> Result<Vec<Candidate>, (Candidate, Candidate)> {
        let best: Vec<Candidate> = candidates
            .iter()
            .copied()
            .filter(|candidate| {
                !candidates
                    .iter()
                    .any(|other| self.more_specific(*other, *candidate))
            })
            .collect();
        if self.is_overload(&best) {
            return Ok(best);
        }
        match &best[..] {
            [] | [_] => Ok(best),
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
                    Some(own) => Ok(vec![*own]),
                    None => Err((*first, rest[0])),
                }
            }
        }
    }

    /// Whether `candidates`, the methods of one name values of a type
    /// have, hold an overload set for some type of value: two methods for
    /// one type of value from `impl`s of one trait that differ in their
    /// inputs, among which a call chooses by its arguments.
    pub(crate) fn has_overload(&self, candidates: &[Candidate]) -> bool {
        candidates.iter().enumerate().any(|(at, a)| {
            candidates[at + 1..].iter().any(|b| {
                let (x, y) = (&self.impls[a.index], &self.impls[b.index]);
                a.index != b.index
                    && x.bounded.same_as(&y.bounded)
                    && match (&x.trait_def, &y.trait_def) {
                        (Some(p), Some(q)) => {
                            p.id() == q.id()
                                && !p.params.is_empty()
                                && !inputs_overlap(x, y, &p.variance())
                        }
                        _ => false,
                    }
            })
        })
    }

    /// Whether `candidates`, more than one, are an overload set: methods of
    /// `impl`s of one trait with type parameters, no two of which a use of
    /// the trait could choose alike, since their inputs differ, as
    /// `Multiply<Int, Duration>` and `Multiply<Duration, Duration>` for
    /// `Duration`. A call chooses among them by its arguments.
    pub(crate) fn is_overload(&self, candidates: &[Candidate]) -> bool {
        let Some(trait_def) = self.common_trait(candidates) else {
            return false;
        };
        if candidates.len() < 2 || trait_def.params.is_empty() {
            return false;
        }
        let variance = trait_def.variance();
        candidates.iter().enumerate().all(|(at, a)| {
            candidates[at + 1..].iter().all(|b| {
                a.index != b.index
                    && !inputs_overlap(&self.impls[a.index], &self.impls[b.index], &variance)
            })
        })
    }

    /// Whether candidate `a` is more specific than `b`: its `impl`'s type
    /// fits inside `b`'s, and not the other way round. An enum's `impl`
    /// of its trait's defaults is the least specific. An ordinary `impl`
    /// is more specific than a `default impl` wherever both apply.
    fn more_specific(&self, a: Candidate, b: Candidate) -> bool {
        let (a, b) = (&self.impls[a.index], &self.impls[b.index]);
        if a.kind == ImplKind::Defaults || b.kind == ImplKind::Defaults {
            return b.kind == ImplKind::Defaults
                && a.kind != ImplKind::Defaults
                && a.bounded.fits(&b.bounded);
        }
        match (a.kind, b.kind) {
            (ImplKind::Written, ImplKind::Default) => may_overlap(&a.bounded, &b.bounded),
            (ImplKind::Default, ImplKind::Written) => false,
            _ => a.bounded.fits(&b.bounded) && !b.bounded.fits(&a.bounded),
        }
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

    /// `object.name`: a field, if the object's type names one; a method,
    /// if values of the object's type have one of that name; a `static fn`,
    /// if the object is a type with one; otherwise a field read through a
    /// type for other fields. `None` if it cannot be read, having reported
    /// it.
    pub(crate) fn member(
        &mut self,
        object: &Operand,
        name: &str,
        name_ref: &NameRef,
        span: Span,
    ) -> Option<Typed> {
        // A generic type named before the dot without its arguments.
        let open = match object.ty {
            Ty::Exact(_) => self.open_types.remove(&object.span),
            _ => None,
        };
        let lookup = match self.member_kind(&object.ty, name, span) {
            MemberKind::Through(method) => {
                let Ty::Exact(inner) = &object.ty else {
                    unreachable!("only a type has members through it");
                };
                let through = Through {
                    inner: (**inner).clone(),
                    open,
                    name: name.into(),
                    name_ref: name_ref.clone(),
                };
                // A call gives the value it is called on: see `call_through`.
                if self.method_callee == Some(span) {
                    self.throughs.insert(span, through);
                    return Some(Typed {
                        node: None,
                        ty: Ty::Error,
                    });
                }
                return self.through_value(&through, &method, span);
            }
            MemberKind::Methods(Lookup::None) if matches!(object.ty, Ty::Exact(_)) => {
                self.report_no_type_member(object, name, name_ref, span);
                return None;
            }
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
            MemberKind::Field => return self.read_named_field(object, name, name_ref, span),
            MemberKind::Mixed { named, lacking } => {
                let name_span = self.span(name_ref.syntax());
                let diagnostic = Diagnostic::error(
                    format!(
                        "{} is a field of some of the values this can be, and a method of the others",
                        quoted(name)
                    ),
                    name_span,
                )
                .with_label(
                    object.span,
                    format!(
                        "this can be `{named}`, which has the field, or `{lacking}`, which has the method"
                    ),
                )
                .with_note("after a dot, a field wins over a method of the same name")
                .with_help("narrow the value first, with `is` or `match`");
                self.report(self.blame(diagnostic, &[object.span]));
                return None;
            }
            MemberKind::Methods(lookup) => lookup,
        };
        if let Lookup::None = lookup {
            return self.read_field(object, name, name_ref, span);
        }
        self.methods_member(object, name, name_ref, lookup, span)
    }

    /// `object.name`, a method that `lookup` found, read at `span`: its
    /// value, bound to the object. `None` if it cannot be read, having
    /// reported it.
    fn methods_member(
        &mut self,
        object: &Operand,
        name: &str,
        name_ref: &NameRef,
        lookup: Lookup,
        span: Span,
    ) -> Option<Typed> {
        match lookup {
            Lookup::None => {
                let name_span = self.span(name_ref.syntax());
                let diagnostic = Diagnostic::error(
                    format!(
                        "{} has no method {}",
                        object.ty.widen().with_article(),
                        quoted(name)
                    ),
                    name_span,
                )
                .with_label(object.span, format!("this is {}", object.ty.with_article()));
                self.report(self.blame(diagnostic, &[object.span]));
                None
            }
            Lookup::Found(candidates) if self.has_overload(&candidates) => {
                self.overloaded(object, name, candidates, None, span)
            }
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

    /// `object.name`, a field that the object's type names, though values
    /// of its type have a method of that name too. Called, as a method
    /// would be, a field that is not a function is reported with the way
    /// to reach the method.
    fn read_named_field(
        &mut self,
        object: &Operand,
        name: &str,
        name_ref: &NameRef,
        span: Span,
    ) -> Option<Typed> {
        let typed = self.read_field(object, name, name_ref, span)?;
        if self.method_callee != Some(span)
            || matches!(
                typed.ty.unfold(),
                Ty::Function(_) | Ty::Lambda(_) | Ty::Error | Ty::Never
            )
        {
            return Some(typed);
        }
        let Lookup::Found(candidates) = self.find_methods(&object.ty, name, &|_| true) else {
            return Some(typed);
        };
        let name_span = self.span(name_ref.syntax());
        let object_text = name_ref
            .syntax()
            .parent()
            .and_then(gcsl2_syntax::ast::Expr::cast)
            .and_then(|field| match field {
                gcsl2_syntax::ast::Expr::Field(field) => field.object(),
                _ => None,
            })
            .map(|object| object.syntax().text().to_string());
        let mut diagnostic = Diagnostic::error(
            format!(
                "{} here is a field, {}, which cannot be called",
                quoted(name),
                typed.ty.with_article()
            ),
            name_span,
        )
        .with_label(object.span, format!("this has the field {}", quoted(name)))
        .with_note("after a dot, a field wins over a method of the same name");
        let through = self.type_reaching(&object.ty, &candidates);
        if let (Some(through), Some(object_text)) = (through, object_text) {
            diagnostic = diagnostic.with_help(format!(
                "to call the method, write `{through}.{}({object_text})`",
                name::display(name)
            ));
        }
        self.report(self.blame(diagnostic, &[object.span]));
        Some(Typed::ERROR)
    }

    /// The name of a type through which the method of `candidates`, found
    /// for a value of type `ty`, is reached: `ty`'s own name, if it has
    /// one, then that of the type of the most specific method's `impl`, or
    /// `Object` for an `impl` for every object. `None` if none is named.
    pub(crate) fn type_reaching(&self, ty: &Ty, candidates: &[Candidate]) -> Option<String> {
        if let Ty::Named(named) = ty {
            return Some(ty.to_string()).filter(|_| !named.def.is_trait());
        }
        let info = &self.impls[candidates.first()?.index];
        match &info.ty {
            Ty::Named(_) => Some(info.ty.to_string()),
            Ty::Object(object) if is_every_object(object) => Some("Object".into()),
            _ => None,
        }
    }

    /// Reports `object.name`, where the object is a type that has neither
    /// a static member nor values with a method of that name.
    fn report_no_type_member(
        &mut self,
        object: &Operand,
        name: &str,
        name_ref: &NameRef,
        span: Span,
    ) {
        let Ty::Exact(inner) = &object.ty else {
            return;
        };
        let name_span = self.span(name_ref.syntax());
        let names: Vec<&str> = self
            .statics
            .keys()
            .chain(self.methods.keys())
            .map(AsRef::as_ref)
            .filter(|candidate| {
                !matches!(
                    self.member_kind(&object.ty, candidate, span),
                    MemberKind::Methods(Lookup::None)
                )
            })
            .collect();
        let mut diagnostic = Diagnostic::error(
            format!("`{inner}` has no static member or method {}", quoted(name)),
            name_span,
        )
        .with_label(object.span, format!("this is the type `{inner}`"));
        if let Some(similar) = crate::suggest::similar(name, names) {
            diagnostic = diagnostic.with_possible_suggestion(
                format!("one with a similar name exists: {}", quoted(similar)),
                name_span,
                name::display(similar),
            );
        }
        self.report(self.blame(diagnostic, &[object.span]));
    }

    /// The method read through a type at `span`, if a call is to give it
    /// the value it is called on: see [`call_through`](Self::call_through).
    pub(crate) fn take_through(&mut self, span: Span) -> Option<Through> {
        self.throughs.remove(&span)
    }

    /// The method of every object, or of every iterable that makes an
    /// object, that `candidate` is, if it is one: the prelude's, in its
    /// `impl Object` or `impl<T> Iterable<T>`.
    fn object_method(&self, candidate: Candidate) -> Option<Method> {
        let info = &self.impls[candidate.index];
        if !info.prelude || info.trait_def.is_some() {
            return None;
        }
        let name = self.def_name(candidate.source);
        // A trait is an alias of its meaning, so it is looked for first.
        if let Ty::Named(named) = &info.ty
            && self
                .prelude
                .behaviors
                .get("Iterable")
                .is_some_and(|iterable| iterable.id() == named.def.id())
        {
            return Method::of_iterable(&name);
        }
        match info.ty.unfold() {
            Ty::Object(object) if is_every_object(object) => Method::of_object(&name),
            _ => None,
        }
    }

    /// The object `object` is, as a method of every object sees it: only the
    /// fields its type lists, as a loop over it does. The object itself, if
    /// its type takes every key.
    fn object_view(&mut self, object: &Operand, span: Span) -> gcsl2_runtime::ir::NodeId {
        let Some(members) = crate::object::object_members(&object.ty) else {
            return object.node;
        };
        let filter = crate::keys::member_filter(&members);
        if members.is_empty() || filter.tests.iter().any(Option::is_none) {
            return object.node;
        }
        self.add(
            NodeKind::View {
                object: object.node,
                filter,
            },
            span,
        )
    }

    /// The method of every object read at `span` as what a call calls, if
    /// one is: see [`object_call_type`](Self::object_call_type).
    pub(crate) fn take_object_call(&mut self, span: Span) -> Option<ObjectCall> {
        self.object_calls.remove(&span)
    }

    /// `callee`, the method `call` reads, with the type its call at `span`
    /// with `args` has: its parameters' and result's types worked out from
    /// the value it is called on, and from the keys it is given. The
    /// arguments it reads are checked here, for the call to use.
    pub(crate) fn object_call_type(
        &mut self,
        call: &ObjectCall,
        callee: Typed,
        args: &[gcsl2_syntax::ast::Arg],
        span: Span,
    ) -> Typed {
        let Ty::Function(declared) = &callee.ty else {
            return callee;
        };
        let mut function = (**declared).clone();
        let receiver = if call.method.is_object() {
            match Receiver::of(&call.receiver) {
                Some(receiver) => receiver,
                None => return callee,
            }
        } else {
            Receiver::default()
        };
        // The type of a callable parameter, with its own parameters'
        // types replaced.
        let callable = |ty: &Ty, params: &[Ty]| -> Option<(Ty, Ty)> {
            let Ty::Function(inner) = ty else {
                return None;
            };
            let mut inner = (**inner).clone();
            for (param, given) in inner.params.iter_mut().zip(params) {
                param.ty = given.clone();
            }
            let result = inner.result.clone();
            Some((Ty::Function(Arc::new(inner)), result))
        };
        match call.method {
            Method::Len | Method::IsEmpty => return callee,
            Method::Keys => function.result = Ty::List(Arc::new(receiver.keys())),
            Method::Values => function.result = Ty::List(Arc::new(receiver.values())),
            Method::Entries => function.result = Ty::List(Arc::new(receiver.pairs())),
            Method::Each | Method::Filter => {
                if let Some((ty, _)) = callable(
                    &function.params[0].ty,
                    &[receiver.keys(), receiver.values()],
                ) {
                    function.params[0].ty = ty;
                }
                if call.method == Method::Filter {
                    function.result = receiver.filtered();
                }
            }
            Method::MapValues => {
                if let Some((ty, mapped)) = callable(&function.params[0].ty, &[receiver.values()]) {
                    function.params[0].ty = ty;
                    function.result = receiver.mapped_values(&mapped);
                }
            }
            Method::MapKeys => {
                if let Some((ty, key)) = callable(&function.params[0].ty, &[receiver.keys()]) {
                    function.params[0].ty = ty;
                    mark_keyed(&key);
                    function.result = crate::object::from_pairs(vec![(key, receiver.values())]);
                }
            }
            Method::Has | Method::Get | Method::Pick | Method::Omit => {
                let keys = self.object_call_keys(args, &receiver);
                function.result = match call.method {
                    Method::Get => Ty::union(
                        keys.first()
                            .and_then(|key| receiver.value_at(key))
                            .into_iter()
                            .chain([Ty::None]),
                    ),
                    Method::Pick | Method::Omit => receiver.selected(call.method, &keys),
                    _ => function.result,
                };
            }
            Method::Merge | Method::MergeDeep => {
                if let Some((arg, at)) = self.object_call_arg(args) {
                    let mut unfit = Vec::new();
                    let merged = if call.method == Method::Merge {
                        crate::object::merged(&call.receiver, &arg, &mut unfit)
                    } else {
                        crate::object::merged_deep(&call.receiver, &arg, &mut unfit)
                    };
                    if let Some(merged) = merged {
                        function.result = merged;
                    }
                    let name = if call.method == Method::Merge {
                        "merge"
                    } else {
                        "mergeDeep"
                    };
                    for Unfit {
                        shown,
                        widened,
                        value,
                        certain,
                    } in unfit
                    {
                        let verb = if certain { "replaces" } else { "could replace" };
                        self.report(
                            Diagnostic::error(
                                format!(
                                    "`{name}` {verb} {shown}, which is {}, with {}",
                                    widened.with_article(),
                                    value.with_article()
                                ),
                                at,
                            )
                            .with_note(
                                "a field can only be replaced by a value of its type, as a spread replaces it",
                            ),
                        );
                    }
                }
            }
            Method::Group | Method::Keyed => {
                let item = call.item.clone().unwrap_or(Ty::Any);
                if let Some((_, key)) =
                    callable(&function.params[0].ty, std::slice::from_ref(&item))
                {
                    mark_keyed(&key);
                    let value = if call.method == Method::Group {
                        Ty::List(Arc::new(item))
                    } else {
                        item
                    };
                    function.result = crate::object::from_pairs(vec![(key, value)]);
                }
            }
            Method::ToObject => {
                let item = call.item.clone().unwrap_or(Ty::Any);
                let mut pairs = Vec::new();
                for member in item.unfold().members().iter() {
                    match member.unfold() {
                        Ty::Tuple(items) if items.len() == 2 => {
                            pairs.push((items[0].clone(), items[1].clone()))
                        }
                        Ty::Never | Ty::Error => {}
                        other => {
                            self.report(Diagnostic::error(
                                format!(
                                    "`toObject` makes an object of `[key, value]` pairs, not of {}",
                                    other.with_article()
                                ),
                                span,
                            ));
                            return Typed {
                                node: callee.node,
                                ty: Ty::Error,
                            };
                        }
                    }
                }
                if let Some((key, _)) = pairs
                    .iter()
                    .find(|(key, _)| crate::keys::not_a_key(key).is_some())
                {
                    self.report(Diagnostic::error(
                        format!(
                            "`toObject` makes keys of the pairs' first items, and a key is a value that can be compared, not {}",
                            key.with_article()
                        ),
                        span,
                    ));
                    return Typed {
                        node: callee.node,
                        ty: Ty::Error,
                    };
                }
                function.result = crate::object::from_pairs(pairs);
            }
        }
        Typed {
            node: callee.node,
            ty: Ty::Function(Arc::new(function)),
        }
    }

    /// The types of the keys a call of `has`, `get`, `pick` or `omit` is
    /// given in `args`, each checked here for the call to use. A key that
    /// no field of `receiver` can have is warned about: the call always
    /// gives `none`, `false`, or skips it. A key spread from a list is
    /// taken as any key.
    fn object_call_keys(
        &mut self,
        args: &[gcsl2_syntax::ast::Arg],
        receiver: &Receiver,
    ) -> Vec<Ty> {
        use gcsl2_syntax::ast::Arg;
        let mut keys = Vec::new();
        for arg in args {
            let Arg::Positional(expr) = arg else {
                keys.push(Ty::Any);
                continue;
            };
            let at = self.span(expr.syntax());
            let typed = self.arg_value(arg, None);
            let ty = typed.ty.clone();
            self.prechecked.push((expr.syntax().text_range(), typed));
            if receiver.never_has(&ty) {
                let shown = match &ty {
                    Ty::Literal(Literal::String(name)) => quoted(name),
                    other => format!("`[{other}]`"),
                };
                self.report(
                    Diagnostic::warning(format!("this object never has a field {shown}"), at)
                        .with_note("its type has no field with this key"),
                );
            }
            keys.push(ty);
        }
        keys
    }

    /// The type of the first argument of a call in `args`, checked here
    /// for the call to use, and where it is.
    fn object_call_arg(&mut self, args: &[gcsl2_syntax::ast::Arg]) -> Option<(Ty, Span)> {
        use gcsl2_syntax::ast::Arg;
        let arg = args.first()?;
        let Arg::Positional(expr) = arg else {
            return None;
        };
        let at = self.span(expr.syntax());
        let typed = self.arg_value(arg, None);
        let ty = typed.ty.clone();
        self.prechecked.push((expr.syntax().text_range(), typed));
        Some((ty, at))
    }

    /// The call at `span` of `through`, a method read through a type at
    /// `callee_span`, with `args` and `trailing`: the first argument is the
    /// value it is called on, given the type named, and the others are the
    /// method's.
    pub(crate) fn call_through(
        &mut self,
        through: &Through,
        callee_span: Span,
        args: &[gcsl2_syntax::ast::Arg],
        trailing: Option<&gcsl2_syntax::ast::BlockExpr>,
        span: Span,
    ) -> Typed {
        use gcsl2_syntax::ast::Arg;
        // What the value given was, only while this call is checked.
        self.through_given = None;
        let shown = through.shown();
        let receiver = match args.first() {
            None => {
                self.report(
                    Diagnostic::error(
                        format!("`{shown}` needs the value it is called on as its first argument"),
                        span,
                    )
                    .with_note("a method called through its type takes the value first"),
                );
                None
            }
            Some(Arg::Positional(expr)) => self.through_receiver(through, expr),
            Some(arg) => {
                let at = self.span(arg.syntax());
                self.report(
                    Diagnostic::error(
                        format!("`{shown}` takes the value it is called on first, by position"),
                        at,
                    )
                    .with_note("a method called through its type takes the value first"),
                );
                None
            }
        };
        let rest = args.get(1..).unwrap_or_default();
        let Some(receiver) = receiver else {
            // The others are checked anyway, for their own errors.
            return self.call_value(Typed::ERROR, callee_span, rest, trailing, None, None, span);
        };
        let outer = self.method_callee.replace(callee_span);
        let callee = self.through_member(through, &receiver, callee_span);
        self.method_callee = outer;
        let dispatch = self.take_dispatch(callee_span);
        if let Some(overload) = self.take_overload(callee_span) {
            return self.call_overload(overload, callee_span, rest, trailing, span);
        }
        let callee = callee.unwrap_or(Typed::ERROR);
        self.through_given = None;
        // A method of every object works out its type from the value it is
        // given: see `method_value_typed`.
        let callee = match self.take_object_call(callee_span) {
            Some(call) => self.object_call_type(&call, callee, rest, span),
            None => callee,
        };
        self.call_value(callee, callee_span, rest, trailing, None, dispatch, span)
    }

    /// The value a method read through a type is called on, `expr`, given
    /// the type named, as an argument is given its parameter's type: an
    /// integer becomes a float, and a distinct type's value its payload.
    /// Given a trait, it keeps its own type, which finds the `impl`. A
    /// generic type named without its arguments takes them from it.
    /// `None` if it is not of that type, having reported it.
    fn through_receiver(
        &mut self,
        through: &Through,
        expr: &gcsl2_syntax::ast::Expr,
    ) -> Option<Operand> {
        let at = self.span(expr.syntax());
        let (typed, target) = match &through.open {
            Some((generic, params)) => {
                let typed = self.expr(expr);
                let mut found: crate::infer::Found = HashMap::new();
                crate::infer::unify(generic, &typed.ty, params, &mut found, at);
                let map: HashMap<DeclId, Ty> = params
                    .iter()
                    .map(|param| {
                        let ty = found.get(param.id()).map_or_else(
                            || param.bound(),
                            |candidates| Ty::union(candidates.iter().map(|(ty, _)| ty.clone())),
                        );
                        (param.id().clone(), ty)
                    })
                    .collect();
                (typed, generic.substitute(&map))
            }
            None if through.trait_named().is_some() => (self.expr(expr), through.inner.clone()),
            None => (
                self.expr_expecting(expr, &through.inner),
                through.inner.clone(),
            ),
        };
        if typed.ty == Ty::Error {
            return None;
        }
        let wrong = |this: &mut Self, ty: &Ty| {
            let diagnostic = Diagnostic::error(
                format!(
                    "`{}` takes {} first: the value it is called on",
                    through.shown(),
                    target.with_article()
                ),
                at,
            )
            .with_primary_label(format!("this is {}", ty.with_article()));
            this.report(this.blame(diagnostic, &[at]));
        };
        if through.trait_named().is_some() {
            // A trait keeps the value's own type, which finds the `impl`.
            if !typed.ty.fits(&target) {
                wrong(self, &typed.ty);
                return None;
            }
            return Some(Operand {
                node: typed.node?,
                ty: typed.ty,
                span: at,
            });
        }
        let ty = typed.ty.clone();
        self.through_given = Some(ty.clone());
        match self.convert(typed, &target, at) {
            Some(Typed {
                node: Some(node), ..
            }) => Some(Operand {
                node,
                ty: target,
                span: at,
            }),
            Some(_) => None,
            None => {
                wrong(self, &ty);
                None
            }
        }
    }

    /// The method `through` reads, of `receiver`, read at `span`: bound to
    /// it, and found as a call of it on a value of the type named finds
    /// it. Through a trait, only that trait's `impl`s are looked in.
    fn through_member(
        &mut self,
        through: &Through,
        receiver: &Operand,
        span: Span,
    ) -> Option<Typed> {
        let name = &*through.name;
        if let Some(trait_def) = through.trait_named().cloned() {
            if let Some((def, function)) = self.trait_member(&receiver.ty, name)
                && def.id() == trait_def.id()
            {
                return self.trait_method_value(receiver, name, &def, function, span);
            }
            let id = trait_def.id().clone();
            let lookup = self.find_methods(&receiver.ty, name, &|info| {
                info.trait_def.as_ref().is_some_and(|def| *def.id() == id)
            });
            return self.methods_member(receiver, name, &through.name_ref, lookup, span);
        }
        match self.method_kind(&receiver.ty, name) {
            MemberKind::Trait(def, function) => {
                self.trait_method_value(receiver, name, &def, function, span)
            }
            MemberKind::Methods(lookup) => {
                self.methods_member(receiver, name, &through.name_ref, lookup, span)
            }
            _ => None,
        }
    }

    /// `Type.method` not called, read at `span`: a function that takes the
    /// value to call it on, then the method's arguments, and calls it. The
    /// method is `method`, as [`member_kind`](Self::member_kind) found it.
    fn through_value(
        &mut self,
        through: &Through,
        method: &MemberKind,
        span: Span,
    ) -> Option<Typed> {
        let shown = through.shown();
        let inner = through.inner.clone();
        let name = &*through.name;
        // The method's type on a value of the type named.
        let function = match method {
            MemberKind::Trait(_, function) => function.clone(),
            MemberKind::Methods(Lookup::Found(candidates)) if self.has_overload(candidates) => {
                self.report(
                    Diagnostic::error(format!("`{shown}` can only be called here"), span)
                        .with_note("its type has several methods of that name, and a call chooses among them by its arguments"),
                );
                return None;
            }
            MemberKind::Methods(Lookup::Found(candidates)) => match &candidates[..] {
                [only] => self.candidate_type(*only, &inner, span)?,
                _ => self.dispatched_type(candidates, &inner, name, span)?,
            },
            MemberKind::Methods(Lookup::Partial(lacking)) => {
                let diagnostic = Diagnostic::error(
                    format!("not every value of `{inner}` has a method {}", quoted(name)),
                    span,
                )
                .with_note(format!("{} has none", lacking.with_article()));
                self.report(diagnostic);
                return None;
            }
            MemberKind::Methods(Lookup::Ambiguous(member, a, b)) => {
                self.report_ambiguous(member, name, *a, *b, span);
                return None;
            }
            _ => return None,
        };
        // Every argument is given: the function cannot leave one out for
        // the method to supply.
        let mut callable = (*with_receiver(&function, &inner)).clone();
        for param in &mut callable.params {
            param.default = false;
        }
        // Its body: the method found on its first input, called with the
        // others.
        self.begin_errors();
        let states = function.params.iter().filter(|p| p.call_only()).count();
        let inputs = callable.params.len() + states;
        let body = self.builder.begin_body(inputs);
        if !self.unlinked() {
            self.builder.set_shape(body, Arc::new(callable.shape()));
            self.record_signature(body, &callable);
            self.record_host_signature(body, &callable);
        }
        let depth = self.builder.depth();
        let mut input = |index: usize| {
            let slot = SlotAt::at(&self.builder, depth, self.builder.input(index));
            // As in an ordinary function, a call through a narrower
            // signature can still need conversion here. In particular
            // the receiver of Float.abs can arrive as an integer.
            let Some(param) = callable.params.get(index) else {
                return slot; // Hidden state.
            };
            let ty = if param.rest {
                Ty::List(Arc::new(param.ty.clone()))
            } else {
                param.ty.clone()
            };
            let Some(plan) = self.full_coercion(&ty) else {
                return slot;
            };
            let read = self.load(slot, span);
            let converted = self.add(NodeKind::Coerce(read, Arc::new(plan)), span);
            self.slot(converted)
        };
        let receiver = input(0);
        let arguments: Vec<_> = (1..inputs).map(input).collect();
        let receiver = Operand {
            node: self.load(receiver, span),
            ty: inner,
            span,
        };
        let outer = self.method_callee.replace(span);
        let callee = self.through_member(through, &receiver, span);
        self.method_callee = outer;
        let dispatch = self.take_dispatch(span);
        let checked = dispatch.is_some();
        if let (Some(callee), false) = (callee.and_then(|value| value.node), checked) {
            // The caller has already bundled a rest and supplied the
            // state of each call-only parameter.
            // Forward those slots and the complete result (states too).
            // Ordering belongs to the call of the wrapper, never its read.
            let args = arguments
                .into_iter()
                .map(|slot| Some(self.slot_ref(slot)))
                .collect();
            let node = self.add(NodeKind::Call { callee, args }, span);
            let fails = function
                .throws
                .as_ref()
                .is_none_or(|throws| throws.errors != Ty::Never || throws.calls_parameter());
            self.mark_fails(node, fails);
            self.builder.set_entry(body, node);
        }
        self.builder.end_body();
        self.end_errors();
        if checked {
            self.report(
                Diagnostic::error(format!("`{shown}` can only be called here"), span)
                    .with_note(
                        "it takes `This`, and the method it calls is found while the program runs, so the call checks what it is given",
                    ),
            );
            return None;
        }
        let node = self.add(
            NodeKind::Closure {
                body,
                up: 0,
                name: shown.into(),
                this: None,
            },
            span,
        );
        Some(Typed::new(node, Ty::Function(Arc::new(callable))))
    }

    /// The trait whose members a value of type `ty` has, if it has one's:
    /// `ty` is the trait, or a type parameter or an enum bounded by it.
    pub(crate) fn receiver_trait(&self, ty: &Ty) -> Option<Arc<TypeDef>> {
        self.receiver_trait_use(ty).map(|(def, _)| def)
    }

    /// The trait whose members a value of type `ty` has, as
    /// [`receiver_trait`](Self::receiver_trait) finds it, with the
    /// arguments it is given: `Iterable<Int>` for a `T: Iterable<Int>`.
    pub(crate) fn receiver_trait_use(&self, ty: &Ty) -> Option<(Arc<TypeDef>, Vec<Ty>)> {
        let mut bound = match ty {
            Ty::Var(var) => var.bound(),
            _ => ty.clone(),
        };
        let mut seen = HashSet::new();
        loop {
            match bound.unfold_plain_aliases() {
                Ty::Var(var) => {
                    // A malformed bound can lead through an identity
                    // alias back to itself during declaration checking.
                    if !seen.insert(var.id().clone()) {
                        return None;
                    }
                    bound = var.bound();
                }
                named => {
                    return self
                        .trait_of(named)
                        .map(|ty| (ty.def.clone(), ty.args.clone()));
                }
            }
        }
    }

    /// The trait a value of type `ty` has the member `name` of, because
    /// `ty` is the trait, or a type parameter or an enum bounded by it, and
    /// that member's type, called on such a value.
    pub(crate) fn trait_member(&self, ty: &Ty, name: &str) -> Option<(Arc<TypeDef>, Arc<FnTy>)> {
        let (trait_def, args) = self.receiver_trait_use(ty)?;
        let info = self.traits.get(trait_def.id())?;
        let member = info.members.iter().find(|member| &*member.name == name)?;
        let member_ty = member.ty.clone()?;
        let mut map = HashMap::new();
        map.insert(info.this.id().clone(), this_type(ty));
        for (param, arg) in trait_def.params.iter().zip(args) {
            map.insert(param.id().clone(), arg);
        }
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
        let args = self
            .receiver_trait_use(&object.ty)
            .map(|(_, args)| args)
            .unwrap_or_default();
        let variance = trait_def.variance();
        let lookup = self.find_methods(&object.ty, name, &|info| {
            info.trait_def.as_ref().is_some_and(|def| def.id() == id)
                && applies_to_use(info, &args, &variance)
        });
        match lookup {
            Lookup::Found(candidates) if self.has_overload(&candidates) => {
                self.overloaded(object, name, candidates, Some(ty), span)
            }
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
    /// value's type is, or is bounded by; else a field, if the value's
    /// type names one; else the methods of that name values of its type
    /// have, among which none means a field is read.
    /// [`member`](Self::member) acts on it, and listing a type's members
    /// asks it of each name, so that the two agree.
    pub(crate) fn member_kind(&self, ty: &Ty, name: &str, span: Span) -> MemberKind {
        self.member_kind_on(&MethodReceiver::new(ty), name, span)
    }

    /// The same lookup, reusing the receiver when listing many names.
    pub(crate) fn member_kind_on(
        &self,
        receiver: &MethodReceiver<'_>,
        name: &str,
        span: Span,
    ) -> MemberKind {
        let ty = receiver.ty;
        if let Ty::Exact(inner) = ty {
            if let Some(member) = self.find_static(inner, name, span) {
                return member;
            }
            // A method of the type's values, reached through the type. A
            // type's own value has no methods: what can be asked about a
            // type is in `inspect`.
            return match self.method_kind(inner, name) {
                MemberKind::Methods(Lookup::None) => MemberKind::Methods(Lookup::None),
                method => MemberKind::Through(Box::new(method)),
            };
        }
        // A value whose type is a trait, or a type parameter or an enum
        // bounded by one, has the trait's members, whatever its `impl`s.
        if let Some((trait_def, function)) = self.trait_member(ty, name) {
            return MemberKind::Trait(trait_def, function);
        }
        // A field the value's type names wins over a method, so a method
        // added to a type never takes a field away. Only a method can
        // share a field's name, so with none, nothing need be asked.
        if self.methods.contains_key(name) && self.receiver_trait(ty).is_none() {
            match naming(receiver, name) {
                Naming::All => return MemberKind::Field,
                Naming::Some { named, lacking } => {
                    return match self.find_methods(&lacking, name, &|_| true) {
                        Lookup::None => MemberKind::Field,
                        _ => MemberKind::Mixed { named, lacking },
                    };
                }
                Naming::None => {}
            }
        }
        MemberKind::Methods(self.find_methods_on(receiver, name, &|_| true))
    }

    /// The method `name` a value of type `ty` has, as
    /// [`member_kind`](Self::member_kind) finds it when no field is read: a
    /// member of a trait its type is, or is bounded by, or the methods its
    /// values have.
    fn method_kind(&self, ty: &Ty, name: &str) -> MemberKind {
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
        let receiver = MethodReceiver::new(ty);
        let visible = names.filter(|candidate| {
            matches!(
                self.member_kind_on(&receiver, candidate, span),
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
        if self.trials.active() {
            self.trials.statics.push(value.binding);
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
        self.specialize_receiver(candidate, receiver, span, function, false)
    }

    fn specialize_receiver(
        &self,
        candidate: Candidate,
        receiver: &Ty,
        span: Span,
        function: &Arc<FnTy>,
        called: bool,
    ) -> Option<Arc<FnTy>> {
        let info = &self.impls[candidate.index];
        if info.vars.is_empty() && info.trait_def.is_none() {
            // Only This can come from the receiver. Most methods of
            // Object never mention it, even on a very wide receiver.
            let this = OnceCell::new();
            let specialized = Ty::Function(function.clone()).substitute_with(&|id| {
                (id == info.this.id()).then(|| this.get_or_init(|| this_type(receiver)).clone())
            });
            let Ty::Function(function) = specialized else {
                unreachable!()
            };
            return Some(function);
        }
        let mut map = type_args(info, receiver, span);
        // The receiver fixes T in `impl<T, U> Add<List<U>, ...> for
        // List<T>`. In a direct call the argument fixes U, so leave it
        // for ordinary call inference. A stored method has no arguments
        // to infer from and still takes the bound.
        let mut argument_vars = Vec::new();
        if called {
            for var in &info.vars {
                if supplied_by_argument(info, var, function) {
                    map.remove(var.id());
                    argument_vars.push(var.clone());
                }
            }
        }
        let this = this_type(receiver);
        map.insert(info.this.id().clone(), this.clone());
        if let Some(trait_def) = &info.trait_def
            && let Some(trait_info) = self.traits.get(trait_def.id())
        {
            map.insert(trait_info.this.id().clone(), this);
            // A default method of a trait with type parameters sees them as
            // this `impl` gives them.
            let args: Vec<Ty> = info
                .trait_args
                .iter()
                .map(|arg| arg.substitute(&map))
                .collect();
            for (param, arg) in trait_def.params.iter().zip(args) {
                map.insert(param.id().clone(), arg);
            }
        }
        // A type parameter worked out from the receiver keeps literal types
        // where the method only gives its values out, and is widened where
        // it takes them in, as `This` is: `[1, 2].without(3)` takes an
        // `Int`, and `reduce`'s callable gives one, while `[1, 2].first()`
        // is `1 | 2` or `none`.
        let mut vars: Vec<Arc<TypeVar>> = info.vars.clone();
        if let Some(trait_def) = &info.trait_def {
            vars.extend(trait_def.params.iter().cloned());
        }
        let mut used = vec![Variance::default(); vars.len()];
        for param in &function.params {
            uses_in(&param.ty, &vars, TAKEN, &HashMap::new(), &mut used, 0);
        }
        for (var, used) in vars.iter().zip(used) {
            if used.taken
                && let Some(ty) = map.get_mut(var.id())
            {
                *ty = ty.widen_literals();
            }
        }
        let Ty::Function(mut function) = substitute_fn(function, &map) else {
            return None;
        };
        if !argument_vars.is_empty() {
            for var in &mut argument_vars {
                // U's bound can itself name a parameter fixed by the
                // receiver. Keep the declaration unchanged for other calls.
                let bound = var.bound();
                if bound.holds_var() {
                    *var = var.with_bound(bound.substitute(&map));
                }
            }
            let signature = Arc::make_mut(&mut function);
            argument_vars.append(&mut signature.type_params);
            signature.type_params = argument_vars;
        }
        Some(function)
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

    /// `ty`, the type of a trait's member, as a call of the methods
    /// `candidates` on a value of type `receiver` has it: the member's own
    /// `throws`, if it says, and otherwise what those methods throw, which
    /// are every method of an `impl` the call can reach, since the
    /// program's `impl`s are known before it runs. Anything, if what one of
    /// them throws is not known yet. Each is checked, for its own errors;
    /// `None` if one is wrong, having reported it.
    fn reached_throws(
        &mut self,
        ty: Arc<FnTy>,
        candidates: &[Candidate],
        receiver: &Ty,
        span: Span,
    ) -> Option<Arc<FnTy>> {
        let mut errors = Vec::with_capacity(candidates.len());
        let mut params: Vec<usize> = Vec::new();
        let mut known = ty.throws.is_none();
        for candidate in candidates {
            let found = self.candidate_type(*candidate, receiver, span)?;
            if !known {
                continue;
            }
            // What it is found to throw later, in mutual recursion, reaches
            // the caller as a call of it does.
            self.note_def_call(candidate.source);
            match &found.throws {
                Some(throws) => {
                    errors.push(throws.errors.clone());
                    for param in &throws.params {
                        if !params.contains(param) {
                            params.push(*param);
                        }
                    }
                }
                None => known = false,
            }
        }
        if !known {
            return Some(ty);
        }
        Some(Arc::new(FnTy {
            throws: Some(Arc::new(crate::ty::Throws {
                params,
                ..crate::ty::Throws::known(Ty::union(errors))
            })),
            ..(*ty).clone()
        }))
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
            Some(ty) => self.reached_throws(ty, candidates, &object.ty, span)?,
            None if candidates.len() == 1 => {
                let candidate = candidates[0];
                let function = self.method_type(candidate.source, span)?;
                self.specialize_receiver(
                    candidate,
                    &object.ty,
                    span,
                    &function,
                    self.method_callee == Some(span),
                )?
            }
            None => self.dispatched_type(candidates, &object.ty, name, span)?,
        };
        if let [only] = candidates {
            // A method of every object sees the fields its type lists, and
            // its call works out its result's type from the value.
            let receiver = match self.object_method(*only) {
                Some(method) => {
                    let item = (!method.is_object())
                        .then(|| {
                            let info = &self.impls[only.index];
                            let map = type_args(info, &object.ty, span);
                            info.vars.first().and_then(|var| map.get(var.id()).cloned())
                        })
                        .flatten();
                    // Through `Object`, which takes every object as it is,
                    // the value is seen by its own type.
                    let seen = match &self.through_given {
                        Some(given) if object.ty.unfold() == &crate::ty::every_object() => {
                            Operand {
                                ty: given.clone(),
                                ..object.clone()
                            }
                        }
                        _ => object.clone(),
                    };
                    self.object_calls.insert(
                        span,
                        ObjectCall {
                            method,
                            receiver: seen.ty.clone(),
                            item,
                        },
                    );
                    if method.sees_view() {
                        let node = self.object_view(&seen, span);
                        self.slot(node)
                    } else {
                        receiver
                    }
                }
                None => receiver,
            };
            let node = self.candidate_node(*only, receiver, span)?;
            if self.method_callee == Some(span) {
                self.offer_ordered_method(span, receiver, name, [only.source]);
            }
            return Some(Typed::new(node, Ty::Function(ty)));
        }
        // Found while the program runs: each candidate tested, most
        // specific first, and the last taking every value left.
        if self.method_callee == Some(span) {
            self.offer_ordered_method(span, receiver, name, candidates.iter().map(|c| c.source));
        }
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
        if let Some(trait_def) = self.common_trait(candidates)
            && let Some(args) = self.dispatched_args(&trait_def, candidates, receiver, span)
        {
            let info = &self.traits[trait_def.id()];
            if let Some(ty) = info
                .members
                .iter()
                .find(|member| &*member.name == name)
                .and_then(|member| member.ty.clone())
            {
                let mut map = HashMap::new();
                map.insert(info.this.id().clone(), this_type(receiver));
                for (param, arg) in trait_def.params.iter().zip(args) {
                    map.insert(param.id().clone(), arg);
                }
                return match substitute_fn(&ty, &map) {
                    Ty::Function(function) => {
                        self.reached_throws(function, candidates, receiver, span)
                    }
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

    /// The arguments of `trait_def`, which every one of `candidates`
    /// implements, as a method found among them while the program runs,
    /// called on a value of type `receiver`, sees them: none for a trait
    /// without type parameters; the receiver's own, if it is a use of the
    /// trait; otherwise, for each parameter the `impl`s give out, the union
    /// of what each gives, and for each other, what they all give, if they
    /// give one type. `None` if they give different types for one that is
    /// not given out, when the methods' own types must agree.
    fn dispatched_args(
        &self,
        trait_def: &Arc<TypeDef>,
        candidates: &[Candidate],
        receiver: &Ty,
        span: Span,
    ) -> Option<Vec<Ty>> {
        if trait_def.params.is_empty() {
            return Some(Vec::new());
        }
        if let Some((def, args)) = self.receiver_trait_use(receiver)
            && def.id() == trait_def.id()
        {
            return Some(args);
        }
        let given: Vec<Vec<Ty>> = candidates
            .iter()
            .map(|candidate| {
                let info = &self.impls[candidate.index];
                let map = type_args(info, receiver, span);
                info.trait_args
                    .iter()
                    .map(|arg| arg.substitute(&map))
                    .collect()
            })
            .collect();
        trait_def
            .variance()
            .iter()
            .enumerate()
            .map(|(index, variance)| {
                let each = given.iter().filter_map(|args| args.get(index).cloned());
                if variance.is_input() {
                    let first = given.first()?.get(index)?.clone();
                    each.into_iter()
                        .all(|arg| arg.same_as(&first))
                        .then_some(first)
                } else {
                    Some(Ty::union(each))
                }
            })
            .collect()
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
                    let why = self.diagnostics.drain_from(before).next();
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
                        if let Some(why) = why {
                            diagnostic = diagnostic.with_note(why.message);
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

    /// The method `name` of `object`, read at `span`, whose `candidates`
    /// are an overload set: kept for the call that reads it, which chooses
    /// among them, of type `ty` if it is a trait's member the object's
    /// type has. Read without a call, it is an error, since nothing
    /// chooses.
    fn overloaded(
        &mut self,
        object: &Operand,
        name: &str,
        candidates: Vec<Candidate>,
        ty: Option<Arc<FnTy>>,
        span: Span,
    ) -> Option<Typed> {
        if self.method_callee != Some(span) {
            let trait_name = self
                .common_trait(&candidates)
                .map_or_else(String::new, |def| shown_name(&def.name).to_string());
            let mut diagnostic = Diagnostic::error(
                format!("{} can only be called here", quoted(name)),
                span,
            )
            .with_note(format!(
                "this has several `impl`s of `{trait_name}`, and a call chooses among them by what it is given"
            ));
            for candidate in &candidates {
                let info = &self.impls[candidate.index];
                diagnostic = diagnostic.with_label(info.span, "one is here");
            }
            self.report(diagnostic);
            return None;
        }
        self.overloads.insert(
            span,
            Overload {
                object: object.clone(),
                name: name.into(),
                candidates,
                ty,
            },
        );
        Some(Typed::new(self.add(NodeKind::Unreachable, span), Ty::Error))
    }

    /// The overload set read at `span` as what a call calls, if there is
    /// one.
    pub(crate) fn take_overload(&mut self, span: Span) -> Option<Overload> {
        self.overloads.remove(&span)
    }

    /// The call at `span`, with `args` and `trailing`, of the method that
    /// `overload` holds, read at `callee_span`: the arguments for the
    /// parameters whose types differ among the methods are checked first,
    /// and choose. A method each argument's type fits is called. An
    /// argument whose type spans several, as `Int | Duration` does, chooses
    /// while the program runs, by a test of its value, and the call gives
    /// the union of their results.
    pub(crate) fn call_overload(
        &mut self,
        overload: Overload,
        callee_span: Span,
        args: &[gcsl2_syntax::ast::Arg],
        trailing: Option<&gcsl2_syntax::ast::BlockExpr>,
        span: Span,
    ) -> Typed {
        use gcsl2_syntax::ast::Arg;
        let Some((groups, types)) = self.overload_types(&overload, span) else {
            return self.call_value(Typed::ERROR, callee_span, args, trailing, None, None, span);
        };
        // The parameters that choose: those whose types differ.
        let first = types[0].clone();
        let choosing: Vec<usize> = (0..first.params.len())
            .filter(|&at| {
                types.iter().any(|ty| {
                    ty.params
                        .get(at)
                        .is_none_or(|param| !param.ty.same_as(&first.params[at].ty))
                })
            })
            .collect();
        let positional: Vec<&gcsl2_syntax::ast::Expr> = args
            .iter()
            .filter_map(|arg| match arg {
                Arg::Positional(expr) => Some(expr),
                _ => None,
            })
            .collect();
        // Each choosing argument, checked: its parameter, its type and the
        // slot that holds it.
        let mut given: Vec<(usize, Ty, SlotAt, Span)> = Vec::new();
        for at in choosing {
            let wanted = first.params[at].name.clone();
            let named = args.iter().find_map(|arg| match arg {
                Arg::Named(named)
                    if named.name().and_then(|name| name.text()).as_deref()
                        == wanted.as_deref() =>
                {
                    named.value()
                }
                _ => None,
            });
            let Some(expr) = positional.get(at).map(|expr| (*expr).clone()).or(named) else {
                continue;
            };
            let arg_span = self.span(expr.syntax());
            // An operand an operator checked already is taken as it is.
            let typed = match self.take_prechecked(expr.syntax().text_range()) {
                Some(typed) => typed,
                None => self.expr(&expr),
            };
            let Some(node) = typed.node else {
                return self.call_value(
                    Typed::ERROR,
                    callee_span,
                    args,
                    trailing,
                    None,
                    None,
                    span,
                );
            };
            let slot = self.slot(node);
            let load = self.load(slot, arg_span);
            self.prechecked.push((
                expr.syntax().text_range(),
                Typed::new(load, typed.ty.clone()),
            ));
            given.push((at, typed.ty, slot, arg_span));
        }
        let callee = self
            .overload_value(&overload, &groups, &types, &given, span)
            .unwrap_or(Typed::ERROR);
        self.call_value(callee, callee_span, args, trailing, None, None, span)
    }

    /// The candidates of `overload` by the type of value they are for, in
    /// order, each group as places among them, and each candidate's type
    /// on the object: on the type of value its group is for, when there
    /// are several. `None`, having reported it, if a method is wrong.
    fn overload_types(&mut self, overload: &Overload, span: Span) -> Option<OverloadTypes> {
        let candidates = &overload.candidates;
        // The value's type chooses a group, and the arguments a method in
        // it.
        let mut groups: Vec<Vec<usize>> = Vec::new();
        for (index, candidate) in candidates.iter().enumerate() {
            let bounded = &self.impls[candidate.index].bounded;
            match groups.iter_mut().find(|group| {
                self.impls[candidates[group[0]].index]
                    .bounded
                    .same_as(bounded)
            }) {
                Some(group) => group.push(index),
                None => groups.push(vec![index]),
            }
        }
        let mut types: Vec<Arc<FnTy>> = Vec::with_capacity(candidates.len());
        for candidate in candidates {
            let receiver = if groups.len() == 1 {
                overload.object.ty.clone()
            } else {
                self.impls[candidate.index].bounded.clone()
            };
            types.push(self.candidate_type(*candidate, &receiver, span)?);
        }
        Some((groups, types))
    }

    /// The value of the method `overload` holds, chosen by the arguments
    /// `given`, each with its parameter's place, its type, the slot that
    /// holds it and where it is: of the type the trait gives its member,
    /// if the object's type is the trait. `None`, having reported it, if
    /// no method takes them.
    fn overload_value(
        &mut self,
        overload: &Overload,
        groups: &[Vec<usize>],
        types: &[Arc<FnTy>],
        given: &[(usize, Ty, SlotAt, Span)],
        span: Span,
    ) -> Option<Typed> {
        let set = OverloadSet {
            object: &overload.object,
            name: &overload.name,
            candidates: &overload.candidates,
            types,
        };
        let callee = if let [group] = groups {
            self.choose_in_group(&set, group, given, span)
        } else {
            self.choose_by_receiver(&set, groups, given, span)
        }?;
        // A trait's member the object's type has is of the type the trait
        // gives it, whichever method is found.
        Some(match &overload.ty {
            Some(ty) => Typed {
                node: callee.node,
                ty: Ty::Function(ty.clone()),
            },
            None => callee,
        })
    }

    /// The value of the method of `set` for its object's value, chosen
    /// while the program runs among `groups`, each the places of the
    /// candidates for one type of value, most specific first: a test of
    /// the object against each group's type in turn, the last taking every
    /// value left, and in each, the method its arguments, `given`, choose.
    fn choose_by_receiver(
        &mut self,
        set: &OverloadSet,
        groups: &[Vec<usize>],
        given: &[(usize, Ty, SlotAt, Span)],
        span: Span,
    ) -> Option<Typed> {
        let receiver = self.slot(set.object.node);
        let count = groups.len();
        let mut tests = Vec::with_capacity(count);
        let mut arms = Vec::with_capacity(count);
        let mut guards = Vec::new();
        let mut functions: Vec<Arc<FnTy>> = Vec::with_capacity(count);
        for (position, group) in groups.iter().enumerate() {
            let bounded = self.impls[set.candidates[group[0]].index].bounded.clone();
            let test = if position + 1 == count {
                ArmTest::Any
            } else {
                if self.report_indistinct(&set.object.ty, &bounded, span) {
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
            let value = self.choose_in_group(set, group, given, span)?;
            let Ty::Function(function) = &value.ty else {
                return None;
            };
            functions.push(function.clone());
            tests.push(test);
            arms.push(value.node?);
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
        // It takes what each argument is given, and gives what any of
        // them gives.
        let mut params = functions[0].params.clone();
        for (at, ty, ..) in given {
            if let Some(param) = params.get_mut(*at) {
                param.ty = ty.clone();
            }
        }
        let function = FnTy {
            params,
            result: Ty::union(functions.iter().map(|function| function.result.clone())),
            ..(*functions[0]).clone()
        };
        Some(Typed::new(node, Ty::Function(Arc::new(function))))
    }

    /// The value of the method of `set` that its arguments, `given`,
    /// choose among `group`, the places of the candidates for one type of
    /// value: the one each argument's type fits, the most specific; while
    /// the program runs, if one argument's type spans several. `None`,
    /// having reported it, if none takes the arguments.
    fn choose_in_group(
        &mut self,
        set: &OverloadSet,
        group: &[usize],
        given: &[(usize, Ty, SlotAt, Span)],
        span: Span,
    ) -> Option<Typed> {
        let types = set.types;
        let takes = |index: usize, at: usize, ty: &Ty| {
            types[index]
                .params
                .get(at)
                .is_some_and(|param| ty.fits(&param.ty))
        };
        // Those every argument fits, less those another takes more
        // specifically, as a parameter of a distinct type is more specific
        // than one of its payload's.
        let narrower = |a: usize, b: usize| {
            given.iter().all(|(at, ..)| {
                let (mine, theirs) = (&types[a].params[*at].ty, &types[b].params[*at].ty);
                mine.fits(theirs) && !theirs.fits(mine)
            })
        };
        let fitting: Vec<usize> = group
            .iter()
            .copied()
            .filter(|&index| given.iter().all(|(at, ty, ..)| takes(index, *at, ty)))
            .collect();
        let fitting: Vec<usize> = fitting
            .iter()
            .copied()
            .filter(|&index| !fitting.iter().any(|&other| narrower(other, index)))
            .collect();
        // A narrower method that takes some of an argument's values takes
        // those: `Int | Duration` fits a parameter of type `Int`, but its
        // `Duration`s go to the method that takes a `Duration`. Then the
        // values choose.
        let narrower_takes_some = fitting.iter().any(|&index| {
            group.iter().any(|&other| {
                other != index
                    && narrower(other, index)
                    && given
                        .iter()
                        .all(|(at, ty, ..)| may_overlap(ty, &types[other].params[*at].ty))
            })
        });
        let values_choose = narrower_takes_some && given.len() == 1;
        if !fitting.is_empty() && !values_choose {
            // Several only if an argument's type fits all, as an error's
            // does: the first is taken.
            return self.overload_callee(set, fitting[0], span);
        }
        let picked: Vec<Candidate> = group.iter().map(|index| set.candidates[*index]).collect();
        let shown = format!(
            "{}.{}",
            self.common_trait(&picked)
                .map_or_else(String::new, |def| shown_name(&def.name).to_string()),
            name::display(set.name)
        );
        let [(at, ty, slot, arg_span)] = given else {
            if let Some((_, ty, _, arg_span)) = given.first() {
                self.report_no_overload(&shown, &picked, ty, *arg_span);
            }
            return None;
        };
        // One argument whose type spans several: each of its members must
        // fit one. A type parameter's values are any its bound allows,
        // which the trait the object's type is bounded by makes fit, so its
        // value chooses among every method that may take it.
        if !ty.holds_var() {
            let members = ty.test_members();
            let lacking = members
                .iter()
                .any(|member| group.iter().all(|&index| !takes(index, *at, member)));
            if members.is_empty() || lacking {
                self.report_no_overload(&shown, &picked, ty, *arg_span);
                return None;
            }
        }
        self.overload_choice(set, group, (*at, ty, *slot), span)
    }

    /// The value of the method of `set` at `index` among its candidates,
    /// bound to the object, of its type on the object.
    fn overload_callee(&mut self, set: &OverloadSet, index: usize, span: Span) -> Option<Typed> {
        let candidate = [set.candidates[index]];
        let ty = set.types[index].clone();
        self.method_value_typed(set.object, set.name, &candidate, Some(ty), span)
    }

    /// The value of the method of `set`, chosen while the program runs
    /// among `group`, the places of its candidates for one type of value,
    /// by the value of the argument for the parameter at `at`, of type
    /// `ty`, in `slot`: a test of it against each method's parameter in
    /// turn, the most specific first, the last taking every value left.
    fn overload_choice(
        &mut self,
        set: &OverloadSet,
        group: &[usize],
        (at, ty, slot): (usize, &Ty, SlotAt),
        span: Span,
    ) -> Option<Typed> {
        let types = set.types;
        // Those that take some of the argument's values, in order.
        let mut arms: Vec<(Ty, Vec<usize>)> = Vec::new();
        for &index in group {
            let function = &types[index];
            let Some(param) = function.params.get(at) else {
                continue;
            };
            if !may_overlap(&ty.vars_as_any(), &param.ty) {
                continue;
            }
            match arms.iter_mut().find(|(taken, _)| taken.same_as(&param.ty)) {
                Some((_, chosen)) => chosen.push(index),
                None => arms.push((param.ty.clone(), vec![index])),
            }
        }
        // The most specific first: an arm comes before every one whose
        // type its own fits inside.
        let mut ordered = Vec::with_capacity(arms.len());
        while !arms.is_empty() {
            let next = arms
                .iter()
                .position(|(mine, _)| {
                    !arms
                        .iter()
                        .any(|(theirs, _)| theirs.fits(mine) && !mine.fits(theirs))
                })
                .unwrap_or(0);
            ordered.push(arms.remove(next));
        }
        let arms = ordered;
        let mut tests = Vec::with_capacity(arms.len());
        let mut nodes = Vec::with_capacity(arms.len());
        let mut guards = Vec::new();
        let mut results = Vec::with_capacity(arms.len());
        let count = arms.len();
        for (position, (taken, chosen)) in arms.iter().enumerate() {
            let test = if position + 1 == count {
                ArmTest::Any
            } else {
                if self.report_indistinct(ty, taken, span) {
                    return None;
                }
                match self.type_test(slot, taken, span) {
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
            let value = self.overload_callee(set, chosen[0], span)?;
            let Ty::Function(function) = &value.ty else {
                return None;
            };
            results.push(function.result.clone());
            tests.push(test);
            nodes.push(value.node?);
        }
        let scrutinee = self.load(slot, span);
        let node = self.add(
            NodeKind::Match {
                scrutinee,
                tests,
                arms: nodes,
                guards,
            },
            span,
        );
        let first = &types[arms[0].1[0]];
        let mut params = first.params.clone();
        params[at].ty = ty.clone();
        let function = FnTy {
            params,
            result: Ty::union(results),
            ..(**first).clone()
        };
        Some(Typed::new(node, Ty::Function(Arc::new(function))))
    }

    /// Reports that no method of the overload set `candidates`, shown as
    /// `shown`, takes the argument at `span`, of type `ty`.
    fn report_no_overload(&mut self, shown: &str, candidates: &[Candidate], ty: &Ty, span: Span) {
        let mut diagnostic = Diagnostic::error(
            format!("no `impl` of `{shown}` here takes {}", ty.with_article()),
            span,
        )
        .with_primary_label(format!("this is {}", ty.with_article()));
        for candidate in candidates {
            let info = &self.impls[candidate.index];
            diagnostic = diagnostic.with_label(info.span, "this one does not");
        }
        self.report(self.blame(diagnostic, &[span]));
    }

    /// How `==`, `!=` and `in` on a list, at `span`, compare two values of
    /// a type with an `impl` of `Equatable`: by their `equalBy()`, which the
    /// prelude's `equalByOf` gives, for the values that carry the marks of
    /// those types. `None` if the program has none, which is most, and the
    /// comparison is the language's own.
    pub(crate) fn equal_by(&mut self, span: Span) -> Option<Box<gcsl2_runtime::ir::EqualBy>> {
        let equatable = self.prelude.behaviors.get("Equatable")?.id().clone();
        let candidates = self.methods.get("equalBy")?;
        let mut tests: Vec<gcsl2_runtime::ir::TypeTest> = Vec::new();
        for candidate in candidates {
            let info = &self.impls[candidate.index];
            if info.broken
                || info
                    .trait_def
                    .as_ref()
                    .is_none_or(|def| def.id() != &equatable)
            {
                continue;
            }
            for member in info.bounded.test_members().iter() {
                if let Ty::Named(named) = member
                    && !named.def.is_alias()
                {
                    tests.push(named.mark_test());
                }
            }
        }
        if tests.is_empty() {
            return None;
        }
        let project = self.def_ref(self.prelude.equal_by_of?, span).node?;
        Some(Box::new(gcsl2_runtime::ir::EqualBy {
            project,
            tests: tests.into(),
        }))
    }

    /// The key `key` computes, at `span`, as a key is made: where the
    /// program has types that say what they are compared by, encoded by
    /// what their values' `equalBy()` gives, so that two keys are the same
    /// when `==` says they are. Most programs have none, and the key is
    /// `key` itself.
    pub(crate) fn key_by(
        &mut self,
        key: gcsl2_runtime::ir::NodeId,
        span: Span,
    ) -> gcsl2_runtime::ir::NodeId {
        match self.equal_by(span) {
            Some(by) => self.add(NodeKind::KeyBy { value: key, by }, span),
            None => key,
        }
    }

    /// How a debug form made at `span` shows values of a type with an
    /// `impl` of `Debug` of its own: by their own `debugString()`, which the
    /// prelude's `debugStringOf` gives, wherever they are in the value
    /// shown. `None` if the program has none, which is most, and the form
    /// is the language's own.
    pub(crate) fn show_by(&mut self, span: Span) -> Option<Box<gcsl2_runtime::ir::EqualBy>> {
        let tests = self.debug_tests()?;
        self.debug_projection(tests, span)
    }

    /// Only the executable needs a function to format a completed root.
    /// Keep the ordinary result as its argument so formatting cannot
    /// duplicate its effects or hide a failure in one of its children.
    pub(crate) fn command_debug_body(&mut self, span: Span) {
        let Some(tests) = self.debug_tests() else {
            return;
        };
        let body = self.builder.begin_body(1);
        let input = crate::SlotAt::at(&self.builder, self.builder.depth(), self.builder.input(0));
        let value = self.load(input, span);
        if let Some(by) = self.debug_projection(tests, span) {
            let root = self.add(NodeKind::ShowBy { value, by }, span);
            self.builder.set_entry(body, root);
            self.builder.set_debug_body(body);
        }
        self.builder.end_body();
    }

    fn debug_tests(&self) -> Option<Arc<[gcsl2_runtime::ir::TypeTest]>> {
        let debug = self.prelude.debug.as_ref()?.id().clone();
        let candidates = self.methods.get("debugString")?;
        let mut tests: Vec<gcsl2_runtime::ir::TypeTest> = Vec::new();
        for candidate in candidates {
            let info = &self.impls[candidate.index];
            if info.prelude
                || info.broken
                || info.trait_def.as_ref().is_none_or(|def| def.id() != &debug)
            {
                continue;
            }
            for member in info.bounded.test_members().iter() {
                if let Ty::Named(named) = member
                    && !named.def.is_alias()
                {
                    tests.push(named.mark_test());
                }
            }
        }
        (!tests.is_empty()).then(|| tests.into())
    }

    fn debug_projection(
        &mut self,
        tests: Arc<[gcsl2_runtime::ir::TypeTest]>,
        span: Span,
    ) -> Option<Box<gcsl2_runtime::ir::EqualBy>> {
        let project = self.def_ref(self.prelude.debug_string_of?, span).node?;
        Some(Box::new(gcsl2_runtime::ir::EqualBy { project, tests }))
    }

    /// The tests of the distinct types and members with an `impl` of
    /// `ToString` of their own, which `print` shows a value of by its
    /// `toString()`: a value of another such type has one only through its
    /// payload, and is shown by its `Debug`. `None` if the program has
    /// none, which is most, and only a value without a mark has its own.
    pub(crate) fn own_to_string(&self) -> Option<Vec<gcsl2_runtime::ir::TypeTest>> {
        let to_string = self.prelude.to_string.as_ref()?.id().clone();
        let candidates = self.methods.get("toString")?;
        let mut tests: Vec<gcsl2_runtime::ir::TypeTest> = Vec::new();
        for candidate in candidates {
            let info = &self.impls[candidate.index];
            if info.broken
                || info
                    .trait_def
                    .as_ref()
                    .is_none_or(|def| def.id() != &to_string)
            {
                continue;
            }
            for member in info.bounded.test_members().iter() {
                if let Ty::Named(named) = member
                    && !named.def.is_alias()
                {
                    tests.push(named.mark_test());
                }
            }
        }
        (!tests.is_empty()).then_some(tests)
    }

    // The language's operations through their traits.

    /// Whether an operation on a value of type `ty` goes through the
    /// prelude's trait `trait_name`, whose member is `method`, rather than
    /// the language's own rules: some value of the type has a type of its
    /// own, a distinct type, an enum's member or a host's type, whose
    /// `impl` of the trait is not the prelude's, as `impl Add<Int, Duration>
    /// for Duration` is beside the prelude's `Int`. A type made only of the
    /// built-in types the language reasons with never does, so their
    /// operations cost nothing more.
    ///
    /// A type of its own has the behavior of its own when the methods it
    /// has for it are not its payload's: a `Duration` over an `Int` with
    /// only `Int`'s `Add` has its payload's, and one with an `impl` of its
    /// own does not; nor does a distinct type over an object with its own
    /// `Iterable`, which has `Contains` through it, where its payload has
    /// none.
    pub(crate) fn has_own_behavior(&self, ty: &Ty, trait_name: &str, method: &str) -> bool {
        // Most types hold no type of their own, which this tells without
        // gathering anything.
        let may_be_own = ty.test_members().iter().any(|member| {
            matches!(member, Ty::Var(_))
                || matches!(member, Ty::Named(named) if !named.def.is_alias())
        });
        if !may_be_own {
            return false;
        }
        let Some(trait_def) = self.prelude.behaviors.get(trait_name) else {
            return false;
        };
        let id = trait_def.id();
        let found = |ty: &Ty| -> Option<Vec<usize>> {
            match self.find_methods(ty, method, &|info| {
                info.trait_def.as_ref().is_some_and(|def| def.id() == id)
            }) {
                Lookup::Found(candidates) => {
                    Some(candidates.iter().map(|candidate| candidate.index).collect())
                }
                _ => None,
            }
        };
        receiver_members(ty).iter().any(|member| match member {
            Ty::Named(named) if !named.def.is_alias() => {
                let own = found(member);
                own.is_some() && own != found(named.payload())
            }
            _ => false,
        })
    }

    /// Whether an operation the language's own rules do not take, on a
    /// value of type `ty`, goes through the prelude's trait `trait_name`,
    /// whose member is `method`: some `impl` of it gives every value of
    /// the type the method, and either one is not the prelude's, or the
    /// type holds a type parameter, whose values only the trait tells
    /// about. Where only the prelude's `impl`s for the built-in types
    /// apply, the language's own rules already said what they take, and
    /// their diagnostic says it better.
    pub(crate) fn behavior_applies(&self, ty: &Ty, trait_name: &str, method: &str) -> bool {
        self.behavior_applies_with(ty, trait_name, method, false)
    }

    /// Whether an operation on a value of type `ty` goes through the
    /// prelude's trait `trait_name`, as [`behavior_applies`] says, or, if
    /// `prelude` is set, because the prelude's `impl`s are the only way
    /// the operation takes a value of none of the built-in types the
    /// language reasons with: a list is ordered by `Comparable`, and a
    /// range answers `in` by `Contains`.
    ///
    /// [`behavior_applies`]: Self::behavior_applies
    pub(crate) fn behavior_applies_with(
        &self,
        ty: &Ty,
        trait_name: &str,
        method: &str,
        prelude: bool,
    ) -> bool {
        let Some(trait_def) = self.prelude.behaviors.get(trait_name) else {
            return false;
        };
        let members = ty.test_members();
        let generic = members.iter().any(|member| matches!(member, Ty::Var(_)));
        let unfixed = prelude
            && !members.is_empty()
            && members
                .iter()
                .all(|member| !Self::fixed_behavior(member) && *member != Ty::Any);
        // A type the runtime provides has no operations of the language's
        // own: the prelude's `impl`s for it are its operations.
        let provided = !members.is_empty() && members.iter().all(|member| *member == Ty::Bytes);
        let id = trait_def.id();
        match self.find_methods(ty, method, &|info| {
            info.trait_def.as_ref().is_some_and(|def| def.id() == id)
        }) {
            Lookup::Found(candidates) => {
                generic
                    || unfixed
                    || provided
                    || candidates
                        .iter()
                        .any(|candidate| !self.impls[candidate.index].prelude)
            }
            _ => false,
        }
    }

    /// Whether some `impl` of the prelude's trait `trait_name` gives every
    /// value of type `ty` its member `method`: for an operation the
    /// language's own rules take none of, as a `for` over a union of a list
    /// and a string, which only `Iterable` takes whole.
    pub(crate) fn behavior_found(&self, ty: &Ty, trait_name: &str, method: &str) -> bool {
        let Some(trait_def) = self.prelude.behaviors.get(trait_name) else {
            return false;
        };
        let id = trait_def.id();
        matches!(
            self.find_methods(ty, method, &|info| {
                info.trait_def.as_ref().is_some_and(|def| def.id() == id)
            }),
            Lookup::Found(_)
        )
    }

    /// Whether every value of type `ty` is of a built-in type whose
    /// operations the language's own rules decide, so that no trait need
    /// be asked: a number, a boolean, a string, a literal of one of them,
    /// or a value that is never made.
    pub(crate) fn fixed_behavior(ty: &Ty) -> bool {
        ty.test_members().iter().all(|member| {
            matches!(
                member,
                Ty::Int | Ty::Float | Ty::Bool | Ty::String | Ty::Literal(_) | Ty::Error
            )
        })
    }

    /// The call of `method`, the member of the prelude's trait
    /// `trait_name`, on `receiver`, with `args`, that an operation at
    /// `span`, shown as `shown`, makes: the method of the `impl` of the
    /// trait for the receiver's type, chosen among several by the
    /// arguments' types, or while the program runs by their values. `None`
    /// if no `impl` gives every value of the receiver's type the method,
    /// which the operation reports as it does without one.
    pub(crate) fn behavior_call(
        &mut self,
        trait_name: &str,
        method: &str,
        receiver: &Operand,
        args: &[Operand],
        shown: &str,
        span: Span,
    ) -> Option<Typed> {
        let trait_def = self.prelude.behaviors.get(trait_name)?.clone();
        let id = trait_def.id().clone();
        // The trait's member, if the receiver's type is the trait or is
        // bounded by it, and the arguments that use of it gives.
        let used = self
            .receiver_trait_use(&receiver.ty)
            .filter(|(def, _)| def.id() == &id);
        let trait_ty = match &used {
            Some(_) => self.trait_member(&receiver.ty, method).map(|(_, ty)| ty),
            None => None,
        };
        let use_args = used.map(|(_, args)| args).unwrap_or_default();
        let variance = trait_def.variance();
        let lookup = self.find_methods(&receiver.ty, method, &|info| {
            info.trait_def.as_ref().is_some_and(|def| def.id() == &id)
                && applies_to_use(info, &use_args, &variance)
        });
        let Lookup::Found(candidates) = lookup else {
            return None;
        };
        let given: Vec<(usize, Ty, SlotAt, Span)> = args
            .iter()
            .enumerate()
            .map(|(at, arg)| (at, arg.ty.clone(), self.slot(arg.node), arg.span))
            .collect();
        let (callee, dispatch) = if self.has_overload(&candidates) {
            let overload = Overload {
                object: receiver.clone(),
                name: method.into(),
                candidates,
                ty: trait_ty,
            };
            let Some((groups, types)) = self.overload_types(&overload, span) else {
                return Some(Typed::ERROR);
            };
            let Some(callee) = self.overload_value(&overload, &groups, &types, &given, span) else {
                return Some(Typed::ERROR);
            };
            (callee, None)
        } else {
            let Some(callee) =
                self.method_value_typed(receiver, method, &candidates, trait_ty, span)
            else {
                return Some(Typed::ERROR);
            };
            (callee, self.take_dispatch(span))
        };
        Some(self.call_with_operands(callee, &given, dispatch, shown, span))
    }

    /// The call at `span` of `callee`, a method an operation shown as
    /// `shown` found, with the operands `given`, each converted to its
    /// parameter's type, as a call converts its arguments.
    pub(crate) fn call_with_operands(
        &mut self,
        callee: Typed,
        given: &[(usize, Ty, SlotAt, Span)],
        dispatch: Option<Dispatch>,
        shown: &str,
        span: Span,
    ) -> Typed {
        let Ty::Function(function) = callee.ty.unfold().clone() else {
            return Typed::ERROR;
        };
        let Some(mut callee_node) = callee.node else {
            return Typed {
                node: None,
                ty: function.result.clone(),
            };
        };
        let mut slots: Vec<SlotAt> = Vec::with_capacity(given.len());
        for (param, (_, ty, slot, at)) in function.params.iter().zip(given) {
            let load = self.load(*slot, *at);
            match self.convert(Typed::new(load, ty.clone()), &param.ty, *at) {
                Some(Typed {
                    node: Some(node), ..
                }) => slots.push(self.slot(node)),
                Some(_) => {
                    return Typed {
                        node: None,
                        ty: function.result.clone(),
                    };
                }
                None => {
                    let diagnostic = Diagnostic::error(
                        format!(
                            "{shown} here takes {}, not {}",
                            param.ty.with_article(),
                            ty.with_article()
                        ),
                        *at,
                    )
                    .with_primary_label(format!("this is {}", ty.with_article()));
                    self.report(self.blame(diagnostic, &[*at]));
                    return Typed::ERROR;
                }
            }
        }
        let given_args = vec![crate::failure::GivenArg::Nothing; slots.len()];
        let throws = self.call_throws(&function, &given_args, None);
        let stepped = self.call_ordered(&function, &given_args, false, span);
        let args: Vec<Option<gcsl2_runtime::ir::SlotRef>> = slots
            .iter()
            .map(|slot| Some(self.slot_ref(*slot)))
            .collect();
        let given_slots: Vec<Option<SlotAt>> = slots.iter().copied().map(Some).collect();
        if let Some(dispatch) = dispatch {
            callee_node = self.checked_dispatch(dispatch, &args, &given_slots, span);
        }
        let node = self.add(
            NodeKind::Call {
                callee: callee_node,
                args,
            },
            span,
        );
        self.mark_fails(node, throws);
        let typed = Typed::new(node, function.result.clone());
        if stepped {
            self.step(typed, span)
        } else {
            typed
        }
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
                .with_note("a value can be interpolated if its type implements `ToString`, as strings, numbers and booleans do");
            // A type before a dot reaches its values' methods, not its own.
            let diagnostic = if matches!(typed.ty, Ty::Exact(_)) {
                diagnostic
            } else {
                diagnostic.with_possible_suggestion(
                    "to show its debug form, call `debugString()`",
                    span,
                    fix,
                )
            };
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

/// Where the name of `param`, a type parameter of a trait or an `impl`, is
/// written, so that a method's scope declares it where its own list does,
/// and tools see one declaration: `fallback` if it was not written in one.
fn param_name_span(param: &TypeVar, fallback: Span) -> Span {
    match param.id() {
        DeclId::At(at, Role::Param) => Span::new(
            at.file,
            TextRange::at(
                at.range.start(),
                gcsl2_diagnostics::TextSize::of(&*param.name),
            ),
        ),
        _ => fallback,
    }
}

/// A place whose values are given out, as a result is.
const GIVEN: Variance = Variance {
    given: true,
    taken: false,
};

/// A place whose values are taken in, as a parameter is.
const TAKEN: Variance = Variance {
    given: false,
    taken: true,
};

/// Adds to `found` how `ty`, used `at`, uses each of `params`: a
/// parameter's parameter is given out, and an argument of a trait with
/// type parameters is used as `table` says that trait uses its own. A
/// generic alias is read through what it names, to a depth that a type
/// that refers to itself cannot pass; any other named type is given its
/// arguments as it is given itself, as fitting compares them.
fn uses_in(
    ty: &Ty,
    params: &[Arc<TypeVar>],
    at: Variance,
    table: &HashMap<DeclId, Vec<Variance>>,
    found: &mut [Variance],
    depth: usize,
) {
    let mut each = |ty: &Ty, at: Variance| uses_in(ty, params, at, table, found, depth);
    match ty {
        Ty::Var(var) => {
            if let Some(index) = params.iter().position(|param| param.id() == var.id()) {
                found[index].given |= at.given;
                found[index].taken |= at.taken;
            }
        }
        Ty::Function(function) => {
            for param in &function.params {
                each(&param.ty, TAKEN.within(at));
            }
            each(&function.result, at);
        }
        Ty::List(inner) | Ty::Type(inner) | Ty::Exact(inner) => each(inner, at),
        Ty::Tuple(items) | Ty::Union(items) => {
            for item in items.iter() {
                each(item, at);
            }
        }
        Ty::Object(object) => {
            for (_, field) in object.fields() {
                each(field, at);
            }
            for spread in object.spreads() {
                each(spread, at);
            }
            for (key, value) in object.keyed_fields().iter().chain(object.rests()) {
                each(key, at);
                each(value, at);
            }
        }
        Ty::Named(named) => match table.get(named.def.id()) {
            Some(uses) => {
                for (arg, used) in named.args.iter().zip(uses) {
                    each(arg, used.within(at));
                }
            }
            None if named.def.is_alias() && !named.args.is_empty() => {
                if depth < 16 {
                    uses_in(named.payload(), params, at, table, found, depth + 1);
                }
            }
            None => {
                for arg in &named.args {
                    each(arg, at);
                }
            }
        },
        _ => {}
    }
}

/// Whether `a` and `b`, two `impl`s of one trait whose parameters are used
/// as `variance` says, can be chosen by the same use with neither the
/// more specific: whether every argument a use chooses, each input, may be
/// the same for both, and no input of one is a distinct type or a member
/// inside the other's, which would make it the more specific, as `impl
/// Multiply<Duration, Duration>` is beside `impl Multiply<Int, Duration>`
/// for a `Duration` that is a distinct `Int`. An output, which an `impl`
/// gives, is not compared: two `impl`s for one type that give it
/// differently are two meanings for one use.
fn inputs_overlap(a: &ImplInfo, b: &ImplInfo, variance: &[Variance]) -> bool {
    let inputs = input_pairs(a, b, variance);
    inputs
        .iter()
        .all(|(mine, theirs)| may_overlap(mine, theirs))
        && !inputs
            .iter()
            .any(|(mine, theirs)| inside_nominal(mine, theirs) || inside_nominal(theirs, mine))
}

/// Whether every input `a` and `b`, two `impl`s of one trait whose
/// parameters are used as `variance` says, give may be the same, whether
/// or not one is the more specific.
fn inputs_overlap_at_all(a: &ImplInfo, b: &ImplInfo, variance: &[Variance]) -> bool {
    input_pairs(a, b, variance)
        .iter()
        .all(|(mine, theirs)| may_overlap(mine, theirs))
}

/// The arguments `a` and `b`, two `impl`s of one trait whose parameters are
/// used as `variance` says, give each input, with their type parameters
/// taken as their bounds.
fn input_pairs(a: &ImplInfo, b: &ImplInfo, variance: &[Variance]) -> Vec<(Ty, Ty)> {
    let bounded = |info: &ImplInfo, arg: &Ty| {
        let bounds: HashMap<DeclId, Ty> = info
            .vars
            .iter()
            .map(|var| (var.id().clone(), var.bound()))
            .collect();
        arg.substitute(&bounds)
    };
    a.trait_args
        .iter()
        .zip(&b.trait_args)
        .zip(variance)
        .filter(|(_, variance)| variance.is_input())
        .map(|((mine, theirs), _)| (bounded(a, mine), bounded(b, theirs)))
        .collect()
}

/// The type of the values both `a` and `b` have, where it can be said:
/// the narrower, if one fits the other; for two object types, one with
/// both's fields; and so on through unions, lists, tuples and type
/// parameters' bounds, as [`may_overlap`] follows them. `None` where it
/// cannot be said.
fn meet(a: &Ty, b: &Ty) -> Option<Ty> {
    meet_in(a, b, 0)
}

fn meet_in(a: &Ty, b: &Ty, depth: usize) -> Option<Ty> {
    if depth > 16 {
        return None;
    }
    if a.fits(b) {
        return Some(a.clone());
    }
    if b.fits(a) {
        return Some(b.clone());
    }
    let each = |a: &Ty, b: &Ty| meet_in(a, b, depth + 1);
    match (a.unfold(), b.unfold()) {
        (Ty::Var(var), _) => each(&var.bound(), b),
        (_, Ty::Var(var)) => each(a, &var.bound()),
        (Ty::Union(members), _) => {
            let parts: Option<Vec<Ty>> = members
                .iter()
                .filter(|member| may_overlap(member, b))
                .map(|member| each(member, b))
                .collect();
            Some(Ty::union(parts?))
        }
        (_, Ty::Union(members)) => {
            let parts: Option<Vec<Ty>> = members
                .iter()
                .filter(|member| may_overlap(a, member))
                .map(|member| each(a, member))
                .collect();
            Some(Ty::union(parts?))
        }
        (Ty::Object(x), Ty::Object(y)) => {
            let plain = |object: &crate::ty::ObjectTy| {
                object.spreads().is_empty()
                    && object.keyed_fields().is_empty()
                    && object.rests().is_empty()
            };
            if !plain(x) || !plain(y) {
                return None;
            }
            let mut fields: Vec<(Arc<str>, Ty)> = Vec::new();
            for (name, mine) in x.fields() {
                let field = match y.lookup(name) {
                    Some(theirs) => each(mine, &theirs)?,
                    None => mine.clone(),
                };
                fields.push((name.clone(), field));
            }
            for (name, theirs) in y.fields() {
                if x.lookup(name).is_none() {
                    fields.push((name.clone(), theirs.clone()));
                }
            }
            Some(Ty::Object(Arc::new(crate::ty::ObjectTy::new(fields))))
        }
        (Ty::Tuple(x), Ty::Tuple(y)) if x.len() == y.len() => {
            let items: Option<Vec<Ty>> = x.iter().zip(y.iter()).map(|(a, b)| each(a, b)).collect();
            Some(Ty::Tuple(items?.into()))
        }
        (Ty::List(x), Ty::List(y)) => Some(Ty::List(Arc::new(each(x, y)?))),
        _ => None,
    }
}

/// Whether `inner` is made of distinct types, enums and members, and fits
/// inside `outer` but not the other way round: whether it is the more
/// specific, as an `impl` for it is.
fn inside_nominal(inner: &Ty, outer: &Ty) -> bool {
    nominal(inner) && inner.fits(outer) && !outer.fits(inner)
}

/// Whether `info`, an `impl` of a trait, is one of those a use of the
/// trait given `args`, used as `variance` says, means: always, for a trait
/// without type parameters.
fn applies_to_use(info: &ImplInfo, args: &[Ty], variance: &[Variance]) -> bool {
    args.is_empty() || receiver_for_use(info, args, variance).is_some()
}

/// The receiver this `impl` covers for one particular use of its trait.
/// For example, `impl<T> Source<T> for T` covers only `Int` when checking
/// whether an enum member implements `Source<Int>`.
fn receiver_for_use(info: &ImplInfo, args: &[Ty], variance: &[Variance]) -> Option<Ty> {
    if args.is_empty() || info.trait_args.len() != args.len() {
        return Some(info.bounded.clone());
    }
    info.head()
        .kept(info.trait_def.as_ref()?.id(), args, variance)
}

/// The method takes this parameter as an argument, directly or through
/// a default method whose signature names the trait's own parameters.
fn supplied_by_argument(info: &ImplInfo, var: &Arc<TypeVar>, function: &FnTy) -> bool {
    let mentions = |ty: &Ty| crate::infer::mentions(ty, std::slice::from_ref(var));
    if mentions(&info.ty) {
        return false;
    }
    let takes = |param: &Arc<TypeVar>| {
        function
            .params
            .iter()
            .any(|p| crate::infer::mentions(&p.ty, std::slice::from_ref(param)))
    };
    takes(var)
        || info.trait_def.as_ref().is_some_and(|def| {
            def.params
                .iter()
                .zip(&info.trait_args)
                .any(|(param, arg)| mentions(arg) && takes(param))
        })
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
    ty.test_members().iter().any(|member| match member {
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
        let members = ty.test_members();
        // Index large unions once per walk, preserving the first instance
        // and its origins. A later bound can overlap a previous batch
        // and must compare against everything already found.
        let index = found.is_empty() && members.len() >= 16;
        let mut literals = HashSet::new();
        let mut rows = HashMap::new();
        for member in members.iter() {
            match member {
                Ty::Var(var) => {
                    if !vars.contains(var.id()) {
                        vars.push(var.id().clone());
                        pending.push(var.bound());
                    }
                }
                Ty::Never | Ty::Error => {}
                other => {
                    let fresh = match other {
                        Ty::Literal(value) if index => literals.insert(value),
                        Ty::Object(row) if index => {
                            let bucket = rows.entry(row.receiver_key()).or_insert_with(Vec::new);
                            if bucket.contains(&row) {
                                false
                            } else {
                                bucket.push(row);
                                true
                            }
                        }
                        _ => !found.contains(other),
                    };
                    if fresh {
                        found.push(other.clone());
                    }
                }
            }
        }
    }
    found
}

#[test]
fn large_receiver_unions_keep_the_first_equal_row_and_distinct_field_orders() {
    use crate::ty::ObjectTy;

    let name = Ty::Literal(Literal::String("a".into()));
    let record = |reverse: bool| {
        let mut fields = vec![("id".into(), name.clone()), ("label".into(), Ty::None)];
        if reverse {
            fields.reverse();
        }
        Ty::Object(Arc::new(ObjectTy::new(fields)))
    };
    let rows: Vec<_> = (0..16)
        .flat_map(|i| [record(i % 2 == 1), name.clone(), Ty::Int])
        .collect();
    let found = receiver_members(&Ty::written_union(rows.iter().cloned()));
    assert_eq!(found, &rows[..4]);
    let (Ty::Object(actual), Ty::Object(first)) = (&found[0], &rows[0]) else {
        unreachable!()
    };
    assert!(Arc::ptr_eq(actual, first));
}

#[test]
fn receiver_rows_with_matching_literals_still_compare_all_other_fields() {
    use crate::ty::ObjectTy;

    let row = |value: Ty, defs: Vec<(Arc<str>, Ty)>| {
        Ty::Object(Arc::new(
            ObjectTy::new(vec![
                ("tag".into(), Ty::Literal(Literal::Bool(true))),
                ("value".into(), value),
            ])
            .with_definitions(defs),
        ))
    };
    let unique = [
        row(Ty::Int, vec![]),
        row(Ty::None, vec![]),
        row(Ty::Int, vec![("test@ok".into(), Ty::Bool)]),
        row(Ty::List(Arc::new(Ty::Bool)), vec![]),
        row(Ty::List(Arc::new(Ty::Int)), vec![]),
    ];
    let ty = Ty::written_union(unique.iter().cycle().take(20).cloned());
    assert_eq!(receiver_members(&ty), unique);
}

/// Whether every member of `ty` is a distinct type, an enum or an enum's
/// member, whose values are told apart by their marks.
fn nominal(ty: &Ty) -> bool {
    let members = ty.test_members();
    !members.is_empty()
        && members
            .iter()
            .all(|member| matches!(member, Ty::Named(named) if !named.def.is_alias()))
}

/// Whether some value can be of both `a` and `b`. Objects are open, so two
/// object types share values unless a field both list cannot be of both
/// its types; two list types share the empty list.
pub(crate) fn may_overlap(a: &Ty, b: &Ty) -> bool {
    Overlap::new(members_overlap).check(a, b)
}

fn members_overlap(a: &Ty, b: &Ty, assumed: &mut Overlap) -> bool {
    if a.fits(b) || b.fits(a) {
        return true;
    }
    match (a, b) {
        (Ty::Var(var), other) | (other, Ty::Var(var)) => assumed.check(&var.bound(), other),
        // A marked value shares values only with a type it fits, or that
        // fits it.
        (Ty::Named(named), _) | (_, Ty::Named(named)) if !named.def.is_alias() => false,
        (Ty::Object(a), Ty::Object(b)) => {
            a.fields().iter().all(|(name, a_ty)| {
                b.lookup(name)
                    .is_none_or(|b_ty| assumed.fields(a_ty, &b_ty))
            }) && a.keyed_fields().iter().all(|(key, a_ty)| {
                b.keyed_field(key)
                    .is_none_or(|b_ty| assumed.fields(a_ty, b_ty))
            })
        }
        (Ty::List(_) | Ty::Tuple(_), Ty::List(_) | Ty::Tuple(_)) => match (a, b) {
            (Ty::Tuple(a), Ty::Tuple(b)) => {
                a.len() == b.len() && a.iter().zip(b.iter()).all(|(a, b)| assumed.fields(a, b))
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
