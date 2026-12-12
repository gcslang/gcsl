//! Types.
//!
//! A type is a set of values. A union, `A | B`, holds the values of both;
//! a literal type, such as `1` or `"debug"`, holds one value; `Any` holds
//! every value. The checker keeps the unions it makes simplified:
//! flattened, without repeats, and without a member that fits inside
//! another, so `1 | Int` is `Int` and `true | false` is `Bool`. A union
//! that is written is kept as written, so that diagnostics show it that
//! way; see [`Ty::written_union`].
//!
//! Object types are structural and open: an object fits a type when it has
//! every field the type lists, in any order, each of a type that fits. It
//! can have more. Union simplification is stricter, so that the members of
//! a union of objects stay apart: an object member is only absorbed by one
//! with the same fields. So `{ kind: "git"; url: String } | { kind: "tar";
//! path: String }` keeps both members, which narrowing tells apart.
//!
//! A tuple type, `[Int, String]`, is a list type with a known length. A
//! list literal has one, and its items keep their literal types.
//!
//! # Named types
//!
//! A type declaration makes a [`TypeDef`], and each use of its name is a
//! [`Ty::Named`]: the definition, the types it is given, and its meaning,
//! worked out the first time it is needed. So a type can refer to itself,
//! as a tree whose nodes hold a list of nodes does, and is still shown by
//! its name. An alias is another name for the type it names, and every
//! question about it is answered by that type. A distinct type, an enum
//! and an enum's member are types of their own: their values fit their
//! payload's type, and only theirs fit them.
//!
//! A declaration is identified by where it is written, its [`DeclId`],
//! not by when it was made, so that it is the same declaration however
//! often, in whatever order and on whichever thread the code that declares
//! it is checked. The marks of a distinct type's values, and of an enum's
//! members', are numbered from it too: see [`TypeDef::mark_number`].
//!
//! A type that refers to itself makes a cycle of references, through its
//! definition, which is broken by clearing every definition's meaning when
//! what declared it is dropped: see [`Meanings`]. A type the checker returns
//! can then be shown, but not checked further.
//!
//! A type parameter is a [`Ty::Var`]. Only its own values fit it, and it
//! fits wherever its bound does.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use gcsl2_diagnostics::Span;
use gcsl2_runtime::ir::{CallShape, NumKind, ParamShape, TypeTest};
use gcsl2_runtime::{FieldName, Int, KeyFilter, Mark, MarkId, Shape, Value};
use gcsl2_syntax::name;

mod display;
mod impl_bounds;
mod narrowing;
mod parameter;
mod union;

/// A type.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Ty {
    /// Integers.
    Int,
    /// Floats.
    Float,
    /// `true` and `false`.
    Bool,
    /// Text.
    String,
    /// `none`, alone.
    None,
    /// One value: an integer, a string or a boolean.
    Literal(Literal),
    /// Lists of the element type.
    List(Arc<Ty>),
    /// Lists of a known length, with a type for each item.
    Tuple(Arc<[Ty]>),
    /// Ranges of integers, as in `0..10`.
    Range,
    /// Runs of bytes: the type `extern "builtin" type Bytes` declares.
    Bytes,
    /// Objects with at least these fields.
    Object(Arc<ObjectTy>),
    /// Any callable. A value of this type has no known call signature.
    Callable,
    /// A callable with a known signature.
    Function(Arc<FnTy>),
    /// One lambda whose body does not decide its parameters' types, which
    /// is checked at each call with the types of that call's arguments. It
    /// fits only itself: given where a callable type is written, it is
    /// checked for that type's parameters, and becomes a callable of it.
    Lambda(Arc<LambdaTy>),
    /// The values of each member, with at least two members; see
    /// [`Ty::union`].
    Union(Arc<[Ty]>),
    /// Every value. A value of type `Any` can be held and passed on, and
    /// nothing else until its type is checked.
    Any,
    /// A type declared with a name: an alias, a distinct type, an enum or
    /// an enum's member, given its type arguments.
    Named(Arc<NamedTy>),
    /// A type parameter.
    Var(Arc<TypeVar>),
    /// `Type<X>`: every type that fits inside `X`, as values.
    Type(Arc<Ty>),
    /// The one type `X`, as a value: the type of the value `X`.
    Exact(Arc<Ty>),
    /// No values: the type of an expression that never gives one, such as
    /// `break`, and of the elements of an empty list.
    Never,
    /// The type of an expression that is already wrong.
    Error,
}

/// The value of a literal type.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Literal {
    /// An integer.
    Int(Int),
    /// A string.
    String(Arc<str>),
    /// `true` or `false`.
    Bool(bool),
}

impl Literal {
    /// The type of every value like this one.
    pub fn base(&self) -> Ty {
        match self {
            Literal::Int(_) => Ty::Int,
            Literal::String(_) => Ty::String,
            Literal::Bool(_) => Ty::Bool,
        }
    }

    /// The literal as a value.
    pub fn value(&self) -> Value {
        match self {
            Literal::Int(value) => Value::Int(value.clone()),
            Literal::String(text) => Value::String(text.clone()),
            Literal::Bool(value) => Value::Bool(*value),
        }
    }
}

/// A single literal or `none`. Two of these types overlap exactly when
/// their values agree, so they can also serve as keys in a lookup table.
#[derive(PartialEq, Eq, Hash)]
pub(crate) enum Scalar<'a> {
    Literal(&'a Literal),
    None,
}

impl<'a> Scalar<'a> {
    pub(crate) fn of(ty: &'a Ty) -> Option<Self> {
        match ty {
            Ty::Literal(value) => Some(Self::Literal(value)),
            Ty::None => Some(Self::None),
            _ => None,
        }
    }
}

/// What a type declaration declares.
#[derive(Clone, Debug)]
pub enum DefKind {
    /// Another name for a type.
    Alias,
    /// A type of its own, whose values are marked.
    Distinct,
    /// An open family of distinct types, whose meaning is its bound.
    Enum {
        /// Whether constructing a member creates it.
        implicit: bool,
    },
    /// A trait: the set of every value whose type implements it. Its
    /// meaning is the union, as written, of the types its `impl`s are
    /// for, so that it is another name for them, as an alias is.
    Trait,
    /// A member of an enum.
    Member {
        /// The enum.
        family: Arc<TypeDef>,
        /// Whether it was created by making a value of it, rather than
        /// declared: a member of an implicit enum, which is its name and
        /// the fields it was made with.
        implicit: bool,
    },
    /// An `extern type`: a type of its own, whose values only its host
    /// makes, which have no payload. Its meaning is `Any`, since its
    /// values are values of no other type, so it fits only itself and
    /// `Any`.
    Extern,
}

/// Which declaration a type, or a type parameter, is: where it is written.
/// So it is the same however often, in whatever order, and on whichever
/// thread the code that declares it is checked, and two declarations are
/// the same exactly when their identities are.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum DeclId {
    /// Written at this place, as this.
    At(Span, Role),
    /// The member of this name of the implicit enum declared at this
    /// place, which has no declaration written: one for each enum and name.
    Member(Span, Arc<str>),
}

/// What a declaration written at a place is: one place can declare more
/// than one, as an enum written with a trait as its bound declares the
/// enum, the trait and the trait's `This`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Role {
    /// The type a declaration's name declares.
    Type,
    /// The trait written inline as an enum's bound.
    InlineTrait,
    /// A type parameter, written at its own place.
    Param,
    /// The `This` of a trait.
    TraitThis,
    /// The `This` of an `impl`.
    ImplThis,
    /// The `This` of the `impl` an enum's bound by a trait makes.
    BoundThis,
}

/// A type declaration: its name, its type parameters, what kind of type
/// it is, and its meaning: what an alias names, a distinct type's or a
/// member's payload, or an enum's bound.
pub struct TypeDef {
    id: DeclId,
    /// Its name as written, as in `Toolchain::C`.
    pub name: Arc<str>,
    /// Its type parameters.
    pub params: Vec<Arc<TypeVar>>,
    /// What kind of type it is.
    pub kind: DefKind,
    /// Its meaning, once it is known.
    target: Mutex<Option<Ty>>,
    /// For a trait with type parameters, its `impl`s and how its members
    /// use each parameter, from which each use's meaning is worked out:
    /// see [`TraitShape`].
    shape: Mutex<Option<Arc<TraitShape>>>,
    /// Whether its meaning refers to itself.
    recursive: AtomicBool,
    /// The checker can ask for a field's widened type while it is still
    /// declaring the other types of the block.
    recursion_checked: AtomicBool,
    /// The attached function, even when this declaration outlives the
    /// scope in which the checker could resolve its definition.
    pub(crate) constructor: OnceLock<Span>,
}

/// How a trait's members use one of its type parameters: whether they
/// give values of it out, in a result, and whether they take them in, in a
/// parameter. A parameter only given out is covariant, and is an output
/// of the trait's `impl`s; any other is an input. A parameter no member
/// uses counts as both.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Variance {
    /// Whether a member gives values of it out.
    pub given: bool,
    /// Whether a member takes values of it in.
    pub taken: bool,
}

impl Variance {
    /// Both ways, as a parameter that is given out and taken in is used.
    pub const BOTH: Variance = Variance {
        given: true,
        taken: true,
    };

    /// Whether a use of the trait chooses it, rather than an `impl`
    /// giving it: whether it is taken in, or not used.
    pub fn is_input(self) -> bool {
        self.taken || !self.given
    }

    /// How it is used inside a place that is used `outer`: a parameter's
    /// parameter is given out, as a result is.
    pub(crate) fn within(self, outer: Variance) -> Variance {
        Variance {
            given: (self.given && outer.given) || (self.taken && outer.taken),
            taken: (self.given && outer.taken) || (self.taken && outer.given),
        }
    }

    /// Whether `mine`, a type given for a parameter used this way, fits
    /// where `theirs` is given: as a result's type fits, as a parameter's
    /// does, or both.
    pub(crate) fn fits(self, mine: &Ty, theirs: &Ty) -> bool {
        let both = !self.given && !self.taken;
        (!(self.given || both) || mine.fits(theirs)) && (!(self.taken || both) || theirs.fits(mine))
    }
}

/// An `impl` of a trait with type parameters, as the trait's meaning reads
/// it: `<T> Iterable<T> for List<T>`.
pub(crate) struct Head {
    /// The `impl`'s type parameters.
    pub(crate) vars: Vec<Arc<TypeVar>>,
    /// The arguments it gives the trait, with its type parameters in them.
    pub(crate) args: Vec<Ty>,
    /// The type it is for, with its type parameters in it.
    pub(crate) ty: Ty,
}

impl Head {
    /// The type this head adds to the meaning of its trait given `args`,
    /// used as `variance` says, if it adds one: the type it is for, with
    /// its type parameters given what `args` says.
    ///
    /// An argument asked for that holds a type parameter, as inside a
    /// generic function, keeps a head whose argument may share values
    /// with it, the parameter taken as any value: a value of the head's
    /// type can be given there. Its bound is not followed, since it can
    /// name this trait, as `T: Add<T, T>` does, whose meaning this is.
    pub(crate) fn kept(&self, owner: &DeclId, args: &[Ty], variance: &[Variance]) -> Option<Ty> {
        self.kept_in(owner, args, variance, &mut impl_bounds::Proof::default())
    }

    fn kept_in(
        &self,
        owner: &DeclId,
        args: &[Ty],
        variance: &[Variance],
        proof: &mut impl_bounds::Proof,
    ) -> Option<Ty> {
        let mut map = HashMap::new();
        for (pattern, arg) in self.args.iter().zip(args) {
            bind(pattern, arg, &self.vars, &mut map);
        }
        // Asking for Source<Any> can keep an impl<T: Int> Source<T>
        // for Box<T>, but only for Box<Int>. Without this restriction a
        // Box<String> could reach a dispatch with no matching method.
        for var in &self.vars {
            let bound = var.bound();
            let Some(ty) = map.get(var.id()) else {
                // No argument fixed this parameter. Use its bound with
                // the other parameters already restricted. Reading a
                // recursive bound once leaves its own variable open.
                map.insert(var.id.clone(), bound.substitute(&map));
                continue;
            };
            if matches!(bound, Ty::Any) || ty.holds_var() {
                continue;
            }
            let bound = bound.substitute(&map);
            if bound.holds_var() {
                continue;
            }
            let bound = if crate::named::refers_to(&bound, owner, &mut Vec::new()) {
                // Check the other impls directly. Reading the payload of
                // this application here would re-enter its OnceLock.
                let Some(limit) = proof.receivers(var.id(), args, &bound) else {
                    continue;
                };
                limit
            } else {
                bound
            };
            if ty.fits(&bound) {
                continue;
            }
            // Keep a narrower bound, or the common alternatives of two
            // unions. Use fitting (which guards recursive pairs) rather
            // than following recursive record fields through an intersection.
            let common = if bound.fits(ty) {
                bound
            } else {
                Ty::union(
                    ty.narrowing_members()
                        .iter()
                        .filter(|part| part.fits(&bound))
                        .chain(
                            bound
                                .narrowing_members()
                                .iter()
                                .filter(|part| part.fits(ty)),
                        )
                        .cloned(),
                )
            };
            if common == Ty::Never {
                return None;
            }
            map.insert(var.id().clone(), common);
        }
        for ((pattern, arg), variance) in self.args.iter().zip(args).zip(variance) {
            let mine = pattern.substitute(&map);
            let kept = if arg.holds_var() {
                crate::traits::may_overlap(&mine, &arg.vars_as_any())
            } else {
                variance.fits(&mine, arg)
            };
            if !kept {
                return None;
            }
        }
        // For impl<X> Source<X> for X, the meaning of Source<T> is
        // T itself. If T is bounded by Source<T>, following its bound
        // would lead straight back to it. Keep the parameter's identity
        // but use the receiver's own bound for this step. A field or
        // list containing X guards the recursion and needs no change.
        for var in &self.vars {
            let given = &map[var.id()];
            if !given.holds_var() || !exposes(&self.ty, var) {
                continue;
            }
            let mut locals = HashMap::new();
            given.any_var(|other| {
                if exposes(given, other) && other.bound_through(owner) {
                    let local = other.with_bound(var.bound().vars_as_any());
                    locals.insert(other.id().clone(), Ty::Var(local));
                }
                false
            });
            if !locals.is_empty() {
                map.insert(var.id().clone(), given.substitute(&locals));
            }
        }
        Some(self.ty.substitute(&map))
    }
}

/// Whether reading the payload of an impl receiver can reach the
/// parameter without first entering a structure.
fn exposes(ty: &Ty, var: &TypeVar) -> bool {
    match ty {
        Ty::Var(other) => other.id() == var.id(),
        Ty::Union(members) => members.iter().any(|ty| exposes(ty, var)),
        Ty::Named(named) if !named.def.is_trait() && named.def.recursion_checked() => {
            exposes(named.payload(), var)
        }
        _ => false,
    }
}

/// What [`TypeDef::shape`] holds for a trait with type parameters.
pub(crate) struct TraitShape {
    /// Its `impl`s.
    pub(crate) heads: Vec<Head>,
    /// How its members use each of its parameters.
    pub(crate) variance: Vec<Variance>,
}

/// Finds in `arg` the types the parameters among `vars` that `pattern`
/// holds are given, where `pattern` names them directly or inside a list,
/// a tuple or a named type's arguments; the first found for each is kept.
/// It reads `arg` as written, without unfolding it, since a type parameter
/// in it can be bounded by the trait whose meaning this works out.
fn bind(pattern: &Ty, arg: &Ty, vars: &[Arc<TypeVar>], map: &mut HashMap<DeclId, Ty>) {
    match (pattern, arg) {
        (Ty::Var(var), _) if vars.iter().any(|known| known.id == var.id) => {
            map.entry(var.id.clone()).or_insert_with(|| arg.clone());
        }
        (Ty::List(mine), Ty::List(theirs)) => bind(mine, theirs, vars, map),
        (Ty::List(mine), Ty::Tuple(items)) => {
            bind(mine, &Ty::union(items.iter().cloned()), vars, map);
        }
        (Ty::Tuple(mine), Ty::Tuple(theirs)) if mine.len() == theirs.len() => {
            for (mine, theirs) in mine.iter().zip(theirs.iter()) {
                bind(mine, theirs, vars, map);
            }
        }
        (Ty::Named(mine), Ty::Named(theirs)) if mine.def.id == theirs.def.id => {
            for (mine, theirs) in mine.args.iter().zip(&theirs.args) {
                bind(mine, theirs, vars, map);
            }
        }
        _ => {}
    }
}

impl TypeDef {
    /// The declaration `id`, named `name`, with `params`, of `kind`, whose
    /// meaning is set later.
    pub(crate) fn new(
        id: DeclId,
        name: Arc<str>,
        params: Vec<Arc<TypeVar>>,
        kind: DefKind,
    ) -> Self {
        Self {
            id,
            name,
            params,
            kind,
            target: Mutex::new(None),
            shape: Mutex::new(None),
            recursive: AtomicBool::new(false),
            recursion_checked: AtomicBool::new(false),
            constructor: OnceLock::new(),
        }
    }

    /// For a trait with type parameters, its `impl`s and how its members
    /// use each parameter, once every `impl` is known.
    pub(crate) fn shape(&self) -> Option<Arc<TraitShape>> {
        self.shape
            .lock()
            .expect("a type's meaning is never poisoned")
            .clone()
    }

    /// Sets what [`shape`](Self::shape) gives.
    pub(crate) fn set_shape(&self, shape: TraitShape) {
        *self
            .shape
            .lock()
            .expect("a type's meaning is never poisoned") = Some(Arc::new(shape));
    }

    /// How the members of this trait use each of its type parameters:
    /// each both ways until that is worked out.
    pub(crate) fn variance(&self) -> Vec<Variance> {
        match self.shape() {
            Some(shape) => shape.variance.clone(),
            None => vec![Variance::BOTH; self.params.len()],
        }
    }

    /// The meaning of this trait, which has type parameters, given `args`:
    /// the written union of the types its `impl`s that apply are for.
    fn trait_meaning(&self, args: &[Ty]) -> Ty {
        let Some(shape) = self.shape() else {
            return self.target();
        };
        // A trait whose `impl`s are for itself means an error, which ends
        // every unfolding of it, as for a trait without parameters.
        if self.target() == Ty::Error {
            return Ty::Error;
        }
        Ty::written_union(
            shape
                .heads
                .iter()
                .filter_map(|head| head.kept(self.id(), args, &shape.variance)),
        )
    }

    /// The member `name` of the implicit enum `family`, which has no
    /// declaration written: one for each enum and name, however many
    /// values of it are made. It has no meaning of its own: a member of an
    /// implicit enum is its name and its fields, and each use of it holds
    /// its fields, as [`NamedTy::implicit`] makes it.
    pub(crate) fn implicit_member(family: Arc<TypeDef>, name: &str) -> TypeDef {
        let full = format!("{}::{name}", family.name);
        let DeclId::At(at, Role::Type) = family.id else {
            unreachable!("an enum is a type declaration")
        };
        TypeDef::new(
            DeclId::Member(at, name.into()),
            full.into(),
            Vec::new(),
            DefKind::Member {
                family,
                implicit: true,
            },
        )
    }

    /// Whether it is a member created by making a value of it.
    pub fn is_implicit(&self) -> bool {
        matches!(self.kind, DefKind::Member { implicit: true, .. })
    }

    /// The member's own name, after its enum's.
    pub fn member_name(&self) -> &str {
        self.name
            .rsplit_once("::")
            .map_or(&*self.name, |(_, name)| name)
    }

    /// Which declaration it is.
    pub fn id(&self) -> &DeclId {
        &self.id
    }

    /// The number its values' marks carry, and an enum's members' marks
    /// carry for it: its file and where its name starts, which no other
    /// type declaration of a program shares.
    pub(crate) fn mark_number(&self) -> u64 {
        match &self.id {
            DeclId::At(span, Role::Type) => {
                (u64::from(span.file.index()) << 32) | u64::from(u32::from(span.range.start()))
            }
            _ => unreachable!("only a type declaration's values are marked"),
        }
    }

    /// Its meaning, with its parameters as they are: `Any` if it is not
    /// known, as once checking has ended.
    pub fn target(&self) -> Ty {
        self.target
            .lock()
            .expect("a type's meaning is never poisoned")
            .clone()
            .unwrap_or(Ty::Any)
    }

    /// Whether its meaning is known yet.
    pub(crate) fn is_resolved(&self) -> bool {
        self.target
            .lock()
            .expect("a type's meaning is never poisoned")
            .is_some()
    }

    /// Sets its meaning.
    pub(crate) fn set_target(&self, ty: Ty) {
        self.recursion_checked.store(false, Ordering::Relaxed);
        *self
            .target
            .lock()
            .expect("a type's meaning is never poisoned") = Some(ty);
    }

    /// Forgets its meaning, and its parameters' bounds, which breaks the
    /// cycle a type that refers to itself makes.
    pub(crate) fn clear(&self) {
        *self
            .target
            .lock()
            .expect("a type's meaning is never poisoned") = None;
        for param in &self.params {
            param.clear_bound();
        }
        // A trait's `impl`s can name it, and their type parameters'
        // bounds can too.
        if let Some(shape) = self
            .shape
            .lock()
            .expect("a type's meaning is never poisoned")
            .take()
        {
            for head in &shape.heads {
                for var in &head.vars {
                    var.clear_bound();
                }
            }
        }
    }

    /// Whether its meaning refers to itself.
    pub fn is_recursive(&self) -> bool {
        self.recursive.load(Ordering::Relaxed)
    }

    pub(crate) fn set_recursive(&self) {
        self.recursive.store(true, Ordering::Relaxed);
    }

    pub(crate) fn check_recursion(&self) {
        if crate::named::refers_to(&self.target(), self.id(), &mut Vec::new()) {
            self.set_recursive();
        }
        self.recursion_checked.store(true, Ordering::Relaxed);
    }

    /// Whether declaration has finished validating recursive references,
    /// including the arguments a generic declaration passes to itself.
    pub(crate) fn recursion_checked(&self) -> bool {
        self.recursion_checked.load(Ordering::Relaxed)
    }

    /// Before declaration finishes, a negative answer can still change as
    /// forward references are filled in. Only reuse it in this walk.
    fn recursive_when_widening(&self, references: &mut crate::named::References) -> bool {
        self.is_recursive() || (!self.recursion_checked() && references.recursive(self))
    }

    /// Whether it is another name for a type: an alias, or a trait,
    /// which names the union of the types its `impl`s are for. Every
    /// question about it is answered by that type.
    pub fn is_alias(&self) -> bool {
        matches!(self.kind, DefKind::Alias | DefKind::Trait)
    }

    /// Whether it is a trait.
    pub fn is_trait(&self) -> bool {
        matches!(self.kind, DefKind::Trait)
    }

    /// The mark of the member of `family` this declares, which is known by
    /// its name, since a member created by constructing it has no
    /// declaration.
    pub(crate) fn member_mark(&self, family: &TypeDef) -> MarkId {
        let name = self
            .name
            .rsplit_once("::")
            .map_or(&*self.name, |(_, name)| name);
        MarkId::Member {
            family: family.mark_number(),
            name: name.into(),
        }
    }

    /// The enum it is a member of, if it is one.
    pub fn family(&self) -> Option<&Arc<TypeDef>> {
        match &self.kind {
            DefKind::Member { family, .. } => Some(family),
            _ => None,
        }
    }
}

/// Type declarations whose meanings are kept by whatever made them: when it
/// is dropped, their meanings are forgotten. A type that refers to itself
/// does so through its declaration, which its meaning holds, so forgetting
/// every meaning breaks those cycles of references; and nothing that uses
/// the types outlives what made them, so nothing forgets a meaning still in
/// use. A type kept after that can be shown, but not checked further.
///
/// A use of a type keeps its meaning too, worked out once, in [`NamedTy`],
/// which no one can forget while the use is borrowed. So that meaning
/// holds only uses made for it, never the use itself or one made before
/// it, and the meanings that uses keep make no cycle: see
/// [`NamedTy::payload`].
#[derive(Default)]
pub(crate) struct Meanings(Vec<Arc<TypeDef>>);

impl Meanings {
    /// Keeps `def`'s meaning, until this is dropped.
    pub(crate) fn own(&mut self, def: Arc<TypeDef>) {
        self.0.push(def);
    }

    /// Members declared in source, including ones no expression mentions.
    pub(crate) fn enum_members(&self) -> impl Iterator<Item = &Arc<TypeDef>> {
        self.0.iter().filter(|def| {
            matches!(
                def.kind,
                DefKind::Member {
                    implicit: false,
                    ..
                }
            )
        })
    }
}

impl Drop for Meanings {
    fn drop(&mut self) {
        for def in &self.0 {
            def.clear();
        }
    }
}

impl fmt::Debug for TypeDef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "TypeDef({} {:?})", self.name, self.id)
    }
}

/// A use of a declared type: the declaration and the types it is given.
pub struct NamedTy {
    /// The declaration.
    pub def: Arc<TypeDef>,
    /// The types it is given, one for each of its parameters.
    pub args: Vec<Ty>,
    /// Its meaning with those types, worked out once; or, for a member of
    /// an implicit enum, its fields, which it is made with.
    expanded: OnceLock<Ty>,
    /// For a member of an implicit enum, where the value it was made from
    /// was made, if it was made from one.
    pub origin: Option<gcsl2_diagnostics::Span>,
}

impl NamedTy {
    /// `def`, given `args`.
    pub fn new(def: Arc<TypeDef>, args: Vec<Ty>) -> Self {
        Self {
            def,
            args,
            expanded: OnceLock::new(),
            origin: None,
        }
    }

    /// `def`, a member of an implicit enum, with `payload`, the type of its
    /// fields, made at `origin`: see [`TypeDef::implicit_member`].
    pub(crate) fn implicit(
        def: Arc<TypeDef>,
        payload: Ty,
        origin: Option<gcsl2_diagnostics::Span>,
    ) -> Self {
        Self {
            def,
            args: Vec::new(),
            expanded: OnceLock::from(payload),
            origin,
        }
    }

    /// Its meaning: what an alias names, a distinct type's or a member's
    /// payload, or an enum's bound, with its type arguments in place of its
    /// parameters.
    ///
    /// It is worked out once and kept, with every use of a type in it made
    /// anew, as `Ty::with_fresh_uses` does. A type that refers to itself
    /// holds a use of itself in its meaning: kept as it is, that use's
    /// meaning would hold that very use, a cycle of references that no one
    /// could break, since the meaning is borrowed from the use. Made anew,
    /// a use only ever holds uses made after it.
    pub fn payload(&self) -> &Ty {
        // While the declarations of a block are being worked out, one may
        // be used before its meaning is known: it is an error until then,
        // which fits anything, and is not remembered.
        const UNKNOWN: &Ty = &Ty::Error;
        if self.expanded.get().is_none() && !self.def.is_resolved() {
            return UNKNOWN;
        }
        self.expanded.get_or_init(|| {
            if self.def.is_trait() && !self.def.params.is_empty() {
                return self.def.trait_meaning(&self.args).with_fresh_uses();
            }
            let target = self.def.target();
            if self.def.params.is_empty() {
                return target.with_fresh_uses();
            }
            let map: HashMap<DeclId, Ty> = self
                .def
                .params
                .iter()
                .zip(&self.args)
                .map(|(param, arg)| (param.id.clone(), arg.clone()))
                .collect();
            target.substitute(&map).with_fresh_uses()
        })
    }
}

impl NamedTy {
    /// The test of whether a value is of this type, which is not an alias:
    /// whether it carries its mark, or, for an enum, a member's.
    pub(crate) fn mark_test(&self) -> TypeTest {
        match self.def.family() {
            Some(family) => TypeTest::Mark(self.def.member_mark(family)),
            None if matches!(self.def.kind, DefKind::Enum { .. }) => {
                TypeTest::Family(self.def.mark_number())
            }
            None => TypeTest::Mark(MarkId::Distinct(self.def.mark_number())),
        }
    }

    /// The mark a value of this type carries, which is not an alias.
    pub(crate) fn mark(&self) -> Mark {
        let id = match self.def.family() {
            Some(family) => self.def.member_mark(family),
            None => MarkId::Distinct(self.def.mark_number()),
        };
        Mark::new_checked_elsewhere(id, crate::named::shown_name(&self.def.name).into())
    }
}

impl PartialEq for NamedTy {
    /// The same declaration, given the same types; a member of an implicit
    /// enum, whose declaration is its enum and its name, with the same
    /// fields, wherever each was made.
    fn eq(&self, other: &Self) -> bool {
        self.def.id == other.def.id
            && self.args == other.args
            && (!self.def.is_implicit() || self.payload() == other.payload())
    }
}

impl Eq for NamedTy {}

impl fmt::Debug for NamedTy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Named({}", self.def.name)?;
        for arg in &self.args {
            write!(f, ", {arg:?}")?;
        }
        f.write_str(")")
    }
}

/// A type parameter: its name and the type it fits inside.
pub struct TypeVar {
    id: DeclId,
    /// Its name.
    pub name: Arc<str>,
    /// The type it fits inside, once it is known. It is kept as a type's
    /// meaning is, and forgotten with the meaning of the declaration it is
    /// a parameter of: a bound can name that declaration, as in `type
    /// Box<T: Box<Int> | Int>`, a cycle of references. See [`Meanings`].
    bound: Mutex<Option<Ty>>,
    /// The concrete type supplied by a bundled document reader's
    /// omitted Type<T> argument. It does not constrain explicit types.
    pub(crate) default_type: OnceLock<Arc<Ty>>,
    /// Whether an object type spreads it, so that only objects can be
    /// given for it.
    spread: AtomicBool,
    /// Whether an object type takes it as a key type, as in `{ [K]: V }`,
    /// so that only a type of values that can be keys can be given for it.
    keyed: AtomicBool,
}

impl TypeVar {
    /// The parameter `id`, named `name`, whose bound is set later.
    pub(crate) fn new(id: DeclId, name: Arc<str>) -> Self {
        Self {
            id,
            name,
            bound: Mutex::new(None),
            default_type: OnceLock::new(),
            spread: AtomicBool::new(false),
            keyed: AtomicBool::new(false),
        }
    }

    /// Whether an object type takes it as a key type, so that only a type
    /// of values that can be keys can be given for it, and its values can
    /// be keys.
    pub fn is_keyed(&self) -> bool {
        self.keyed.load(Ordering::Relaxed)
    }

    pub(crate) fn set_keyed(&self) {
        self.keyed.store(true, Ordering::Relaxed);
    }

    /// Whether an object type spreads it, so that only objects can be
    /// given for it.
    pub fn is_spread(&self) -> bool {
        self.spread.load(Ordering::Relaxed)
    }

    pub(crate) fn set_spread(&self) {
        self.spread.store(true, Ordering::Relaxed);
    }

    /// Which parameter it is.
    pub fn id(&self) -> &DeclId {
        &self.id
    }

    /// The type it fits inside: `Any` unless one is written.
    pub fn bound(&self) -> Ty {
        self.bound
            .lock()
            .expect("a parameter's bound is never poisoned")
            .clone()
            .unwrap_or(Ty::Any)
    }

    /// Sets the type it fits inside, unless it is set already.
    pub(crate) fn set_bound(&self, bound: Ty) {
        self.bound
            .lock()
            .expect("a parameter's bound is never poisoned")
            .get_or_insert(bound);
    }

    pub(crate) fn with_bound(&self, bound: Ty) -> Arc<Self> {
        let local = Self::new(self.id.clone(), self.name.clone());
        local.set_bound(bound);
        if self.is_spread() {
            local.set_spread();
        }
        if self.is_keyed() {
            local.set_keyed();
        }
        Arc::new(local)
    }

    /// Does a chain of open trait arguments lead back to this
    /// parameter through `owner`? Keep following other parameters so
    /// a dependency such as T: Source<U>, U: Source<Int> stays exact.
    fn bound_through(&self, owner: &DeclId) -> bool {
        // A blanket impl can also be reached through another trait's
        // receiver. Follow the already declared receiver types, never
        // a trait use whose payload we may be initialising right now.
        fn reaches(ty: &Ty, owner: &DeclId, seen: &mut HashSet<SimpleArgument>) -> bool {
            match ty {
                Ty::Named(named) if named.def.id() == owner => true,
                // Reading the declaration of Alias<Id<X>> gives a
                // parameter. Its applied payload gives Id<X>. Two uses
                // of Alias with different arguments can expose different
                // traits, including one reached only in a later arm.
                Ty::Named(named) if !named.def.is_trait() && named.def.recursion_checked() => {
                    if let Some(key) = SimpleArgument::of(ty, &mut 32)
                        && !seen.insert(key)
                    {
                        return false;
                    }
                    reaches(named.payload(), owner, seen)
                }
                Ty::Named(named) => {
                    let key = SimpleArgument::Declared(Arc::as_ptr(&named.def), Box::new([]));
                    seen.insert(key) && reaches(&named.def.target(), owner, seen)
                }
                Ty::Union(members) => members.iter().any(|ty| reaches(ty, owner, seen)),
                _ => false,
            }
        }

        let mut pending = vec![(self.bound(), false)];
        let mut seen = HashSet::new();
        while let Some((ty, through)) = pending.pop() {
            match ty {
                Ty::Named(ref named) if named.def.is_trait() => {
                    let through = through || reaches(&ty, owner, &mut HashSet::new());
                    for arg in &named.args {
                        arg.any_var(|var| {
                            pending.push((Ty::Var(var.clone()), through));
                            false
                        });
                    }
                }
                Ty::Named(named) if named.def.recursion_checked() => {
                    pending.push((named.payload().clone(), through));
                }
                Ty::Union(members) => {
                    pending.extend(members.iter().cloned().map(|member| (member, through)));
                }
                Ty::Var(var) if through && var.id() == self.id() => return true,
                Ty::Var(var) if seen.insert((var.id().clone(), through)) => {
                    pending.push((var.bound(), through));
                }
                _ => {}
            }
        }
        false
    }

    /// Break a cycle discovered when the aliases in a forward bound
    /// resolve. The diagnostic is on the parameter declaration.
    pub(crate) fn reject_bound(&self) {
        *self
            .bound
            .lock()
            .expect("a parameter's bound is never poisoned") = Some(Ty::Error);
    }

    /// Forgets the type it fits inside, as [`TypeDef::clear`] forgets a
    /// meaning.
    fn clear_bound(&self) {
        *self
            .bound
            .lock()
            .expect("a parameter's bound is never poisoned") = None;
    }
}

impl PartialEq for TypeVar {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl Eq for TypeVar {}

impl fmt::Debug for TypeVar {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Var({} {:?})", self.name, self.id)
    }
}

/// The type of an object: its fields' names and types, in order, and the
/// type parameters whose values it holds every field of, as in `{ ...T;
/// built: Bool }`. A field it lists replaces a parameter's field of the
/// same name.
///
/// It can also say where each field was written, for tools: its
/// [origins](ObjectTy::origins). They are not part of the type: two types
/// that differ only in them are equal, and are shown the same.
#[derive(Clone)]
pub struct ObjectTy {
    fields: Vec<(Arc<str>, Ty)>,
    field_index: NameIndex,
    data_record: OnceLock<bool>,
    spreads: Vec<Ty>,
    /// The fields whose keys are not names, each a literal type or `None`,
    /// as in `{ [80]: String }`.
    keyed: Vec<(Ty, Ty)>,
    /// The types of other fields: each the type of their keys and of their
    /// values, as in `{ [String]: Int }`. An object can have any number of
    /// them, so reading one gives an optional value.
    rests: Vec<(Ty, Ty)>,
    /// The definitions of kinds other than `fn` its objects hold, by their
    /// kinded keys, as in `test@boots`. They are not fields: no written
    /// type names one, and fitting does not look at them.
    definitions: Vec<(Arc<str>, Ty)>,
    /// Where its fields were written, if a checker that records facts made
    /// it.
    origins: Option<IndexedOrigins>,
}

/// Wide records are often queried once for every name, for example to
/// list completions or follow fields leaving a module. Index the positions
/// lazily without changing declaration order or copying names. Use a
/// separate index for origins, which may be absent, reordered or retained
/// for fields a narrowed type no longer has.
#[derive(Clone)]
struct NameIndex(Option<Arc<WideNames>>);

#[derive(Default)]
struct WideNames {
    order: OnceLock<Box<[usize]>>,
    filter: OnceLock<Arc<KeyFilter>>,
}

impl NameIndex {
    const MIN_FIELDS: usize = 32;

    fn new(len: usize) -> Self {
        Self((len >= Self::MIN_FIELDS).then(Arc::default))
    }

    /// Stable order keeps equal names in their original source order.
    fn order<T>(&self, entries: &[(Arc<str>, T)]) -> Option<&[usize]> {
        Some(self.0.as_ref()?.order.get_or_init(|| {
            let mut order: Vec<_> = (0..entries.len()).collect();
            order.sort_by_key(|&i| &entries[i].0);
            order.into_boxed_slice()
        }))
    }

    /// The first matching entry, including when an unfinished program
    /// declares the same name more than once.
    fn position<T>(&self, entries: &[(Arc<str>, T)], name: &str) -> Option<usize> {
        let Some(order) = self.order(entries) else {
            return entries.iter().position(|(key, _)| &**key == name);
        };
        let at = order.partition_point(|&i| &*entries[i].0 < name);
        let &i = order.get(at)?;
        (&*entries[i].0 == name).then_some(i)
    }
}

/// Where the fields of an object type were written, for tools: for each
/// field, by its name, each place a value of the type could have had it
/// written, as the key of the symbol declared there, in order. An object
/// block's field is its binding's symbol; a written object type's field
/// is a symbol of its own, declared at its name. See [`crate::facts`].
///
/// A field whose origins are not known has none. A name can be here that
/// the type no longer lists, which nothing reads.
pub type Origins = Arc<[(Arc<str>, Arc<[crate::facts::SymbolKey]>)]>;

/// Keep the lazy index with the places it describes. A spread can look
/// up each field in turn without retaining the entire object type.
#[derive(Clone)]
pub(crate) struct IndexedOrigins {
    fields: Origins,
    index: NameIndex,
}

impl IndexedOrigins {
    pub(crate) fn get(&self, name: &str) -> Option<&Arc<[crate::facts::SymbolKey]>> {
        let i = self.index.position(&self.fields, name)?;
        Some(&self.fields[i].1)
    }
}

impl PartialEq for ObjectTy {
    fn eq(&self, other: &Self) -> bool {
        RecordComparison::default().same(self, other)
    }
}

impl Eq for ObjectTy {}

/// Two computations can infer the same record independently. The fields
/// stay borrowed for this comparison, so a pair of addresses is enough
/// to recognize a subtree that appeared under another field. Field order
/// and the other written parts of each type still matter for exact equality.
#[derive(Default)]
struct RecordComparison {
    visits: usize,
    seen: Option<HashSet<(*const ObjectTy, *const ObjectTy)>>,
}

impl RecordComparison {
    fn same(&mut self, a: &ObjectTy, b: &ObjectTy) -> bool {
        if std::ptr::eq(a, b) {
            return true;
        }
        self.visits += 1;
        if self.visits > 32 && !self.seen.get_or_insert_default().insert((a, b)) {
            return true;
        }
        self.fields(&a.fields, &b.fields)
            && a.spreads == b.spreads
            && self.fields(&a.keyed, &b.keyed)
            && self.fields(&a.rests, &b.rests)
            && self.fields(&a.definitions, &b.definitions)
    }

    fn fields<K: Eq>(&mut self, a: &[(K, Ty)], b: &[(K, Ty)]) -> bool {
        a.len() == b.len()
            && a.iter()
                .zip(b)
                .all(|((ka, a), (kb, b))| ka == kb && self.value(a, b))
    }

    fn value(&mut self, a: &Ty, b: &Ty) -> bool {
        match (a, b) {
            (Ty::Object(a), Ty::Object(b)) => self.same(a, b),
            (Ty::List(a), Ty::List(b))
            | (Ty::Type(a), Ty::Type(b))
            | (Ty::Exact(a), Ty::Exact(b)) => Arc::ptr_eq(a, b) || self.value(a, b),
            (Ty::Tuple(a), Ty::Tuple(b)) | (Ty::Union(a), Ty::Union(b)) => {
                Arc::ptr_eq(a, b)
                    || (a.len() == b.len() && a.iter().zip(b.iter()).all(|(a, b)| self.value(a, b)))
            }
            _ => a == b,
        }
    }
}

impl fmt::Debug for ObjectTy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut debug = f.debug_struct("ObjectTy");
        debug
            .field("fields", &self.fields)
            .field("spreads", &self.spreads)
            .field("keyed", &self.keyed)
            .field("rests", &self.rests);
        if !self.definitions.is_empty() {
            debug.field("definitions", &self.definitions);
        }
        debug.finish()
    }
}

/// For each field in order of first appearance, all the places it
/// could have been written. When many records widen to the same type,
/// collect and sort each field's places once, sharing unchanged lists.
fn merge_origins<'a>(mut sources: impl Iterator<Item = &'a Origins>) -> Option<Origins> {
    let first = sources.next()?;
    let mut rest = sources
        .skip_while(|other| Arc::ptr_eq(first, other))
        .peekable();
    if rest.peek().is_none() {
        return Some(first.clone());
    }
    let mut merged: Vec<_> = first
        .iter()
        .map(|(name, places)| (name, places, None))
        .collect();
    // These positions grow as new names appear, unlike the index of a
    // finished object. Keep the first position even for duplicate fields.
    let mut positions = HashMap::new();
    for source in rest {
        for (name, places) in source.iter() {
            let entry = if merged.len() < NameIndex::MIN_FIELDS {
                merged.iter_mut().find(|(field, ..)| *field == name)
            } else {
                if positions.is_empty() {
                    positions.reserve(merged.len());
                    for (i, &(field, ..)) in merged.iter().enumerate() {
                        positions.entry(field).or_insert(i);
                    }
                }
                let i = *positions.entry(name).or_insert(merged.len());
                merged.get_mut(i)
            };
            match entry {
                Some((_, known, extra)) => {
                    if !Arc::ptr_eq(known, places) {
                        extra
                            .get_or_insert_with(|| known.to_vec())
                            .extend_from_slice(places);
                    }
                }
                None => merged.push((name, places, None)),
            }
        }
    }
    Some(
        merged
            .into_iter()
            .map(|(name, known, extra)| {
                let places = match extra {
                    None => known.clone(),
                    Some(mut all) => {
                        all.sort();
                        all.dedup();
                        all.into()
                    }
                };
                (name.clone(), places)
            })
            .collect(),
    )
}

impl ObjectTy {
    /// The type of objects with `fields`, in order.
    pub fn new(fields: Vec<(Arc<str>, Ty)>) -> Self {
        Self::spreading(Vec::new(), fields)
    }

    /// The type of objects with every field of a value of each of
    /// `spreads`, type parameters, and then `fields`.
    pub fn spreading(spreads: Vec<Ty>, fields: Vec<(Arc<str>, Ty)>) -> Self {
        Self::keyed(spreads, fields, Vec::new(), Vec::new())
    }

    /// The type of objects with `fields`, the fields `keyed` whose keys are
    /// not names, and other fields of the types `rests` gives.
    pub fn keyed(
        spreads: Vec<Ty>,
        fields: Vec<(Arc<str>, Ty)>,
        keyed: Vec<(Ty, Ty)>,
        rests: Vec<(Ty, Ty)>,
    ) -> Self {
        Self {
            field_index: NameIndex::new(fields.len()),
            data_record: OnceLock::new(),
            fields,
            spreads,
            keyed,
            rests,
            definitions: Vec::new(),
            origins: None,
        }
    }

    /// This type with `fields` in place of its own, and the same spreads,
    /// keys, types for other fields, definitions and origins.
    pub fn with_fields(&self, fields: Vec<(Arc<str>, Ty)>) -> Self {
        Self {
            field_index: NameIndex::new(fields.len()),
            data_record: OnceLock::new(),
            fields,
            spreads: self.spreads.clone(),
            keyed: self.keyed.clone(),
            rests: self.rests.clone(),
            definitions: self.definitions.clone(),
            origins: self.origins.clone(),
        }
    }

    /// This type, whose objects hold `definitions`, by their kinded keys.
    pub(crate) fn with_definitions(mut self, definitions: Vec<(Arc<str>, Ty)>) -> Self {
        self.definitions = definitions;
        self
    }

    /// The definitions of other kinds its objects hold, by their kinded
    /// keys, in order.
    pub fn definitions(&self) -> &[(Arc<str>, Ty)] {
        &self.definitions
    }

    /// The type of the definition whose kinded key is `key`, if its objects
    /// hold one.
    pub fn definition(&self, key: &str) -> Option<&Ty> {
        self.definitions
            .iter()
            .find_map(|(listed, ty)| (&**listed == key).then_some(ty))
    }

    /// Where its fields were written, if that is known.
    pub fn origins(&self) -> Option<&Origins> {
        self.origins.as_ref().map(|origins| &origins.fields)
    }

    pub(crate) fn indexed_origins(&self) -> Option<IndexedOrigins> {
        self.origins.clone()
    }

    /// Where its field `name` was written, if that is known.
    pub fn field_origins(&self, name: &str) -> Option<&Arc<[crate::facts::SymbolKey]>> {
        self.origins.as_ref()?.get(name)
    }

    /// This type, with `origins` for where its fields were written.
    pub(crate) fn with_origins(mut self, origins: Option<Origins>) -> Self {
        self.set_origins(origins);
        self
    }

    fn set_origins(&mut self, origins: Option<Origins>) {
        self.origins = origins.map(|fields| IndexedOrigins {
            index: NameIndex::new(fields.len()),
            fields,
        });
    }

    /// This type, made from `from`, with its origins and the definitions
    /// its objects hold.
    pub(crate) fn carrying(mut self, from: &ObjectTy) -> Self {
        if self.definitions.is_empty() {
            self.definitions.clone_from(&from.definitions);
        }
        if from.origins.is_some() {
            self.origins.clone_from(&from.origins);
        }
        self
    }

    /// Whether an object of this type can have the field named `name`: it
    /// lists it, a type parameter it spreads can have it, or a type for its
    /// other fields takes it.
    pub fn takes(&self, name: &str) -> bool {
        let literal = Ty::Literal(Literal::String(name.into()));
        self.lookup(name).is_some()
            || !self.spreads.is_empty()
            || self.rests.iter().any(|(key, _)| literal.fits(key))
    }

    /// The fields whose keys are not names, each with its key's literal
    /// type.
    pub fn keyed_fields(&self) -> &[(Ty, Ty)] {
        &self.keyed
    }

    /// The types of other fields: of their keys and of their values.
    pub fn rests(&self) -> &[(Ty, Ty)] {
        &self.rests
    }

    /// Whether it lists nothing but named fields.
    pub fn is_plain(&self) -> bool {
        self.spreads.is_empty() && self.keyed.is_empty() && self.rests.is_empty()
    }

    /// Only a plain object's filter is determined by its ordered field
    /// names alone. No type tests or per-program table indices can escape.
    pub(crate) fn named_filter(&self) -> Option<&OnceLock<Arc<KeyFilter>>> {
        let names = self.field_index.0.as_ref()?;
        self.is_plain().then_some(&names.filter)
    }

    /// A plain record of uniquely named, unmarked data. Passing it to a
    /// parameter of its own type needs no conversion, even inside a list
    /// or a tuple. A method, by contrast, might need its receiver bound.
    /// Only follow other records (which cache this answer too) and one
    /// layer of list or tuple at a time, never aliases or type parameters.
    pub(crate) fn is_data_record(&self) -> bool {
        fn data(ty: &Ty) -> bool {
            match ty {
                Ty::Literal(_)
                | Ty::Int
                | Ty::Float
                | Ty::Bool
                | Ty::String
                | Ty::None
                | Ty::Range
                | Ty::Bytes => true,
                Ty::Object(row) => row.is_data_record(),
                _ => false,
            }
        }
        *self.data_record.get_or_init(|| {
            self.is_plain()
                && self.fields.iter().enumerate().all(|(i, (name, ty))| {
                    self.field(name).is_some_and(|(at, _)| at == i)
                        && match ty {
                            Ty::List(item) => data(item),
                            Ty::Tuple(items) => items.iter().all(data),
                            _ => data(ty),
                        }
                })
        })
    }

    /// As in `Fitting::fits`, only a direct untyped lambda can't be
    /// held as Any. A known data record can't contain one.
    fn values_fit_any(&self) -> bool {
        if self.data_record.get() == Some(&true) {
            return true;
        }
        let listed = self.fields.iter().map(|(_, ty)| ty);
        let others = self.keyed.iter().chain(&self.rests).map(|(_, ty)| ty);
        listed.chain(others).all(|ty| !matches!(ty, Ty::Lambda(_)))
    }

    /// The type of the field whose key is the literal type `key`, if it
    /// lists one.
    pub fn keyed_field(&self, key: &Ty) -> Option<&Ty> {
        self.keyed
            .iter()
            .find_map(|(listed, ty)| (listed == key).then_some(ty))
    }

    /// The type parameters whose values' fields it holds.
    pub fn spreads(&self) -> &[Ty] {
        &self.spreads
    }

    /// The type of the field named `name`, whether it is listed or comes
    /// from a spread of a type parameter, whose bound says what it is.
    pub fn lookup(&self, name: &str) -> Option<Ty> {
        if let Some((_, ty)) = self.field(name) {
            return Some(ty.clone());
        }
        self.spreads
            .iter()
            .rev()
            .find_map(|spread| spread.field(name))
    }

    /// The fields' names and types, in order.
    pub fn fields(&self) -> &[(Arc<str>, Ty)] {
        &self.fields
    }

    /// The index and type of the field named `name`.
    pub fn field(&self, name: &str) -> Option<(usize, &Ty)> {
        let i = self.field_index.position(&self.fields, name)?;
        Some((i, &self.fields[i].1))
    }

    /// Object methods enumerate the last listing of a repeated name.
    pub(crate) fn last_field(&self, name: &str) -> Option<&Ty> {
        let Some(order) = self.field_index.order(&self.fields) else {
            return self
                .fields
                .iter()
                .rev()
                .find(|(key, _)| &**key == name)
                .map(|(_, ty)| ty);
        };
        let end = order.partition_point(|&i| &*self.fields[i].0 <= name);
        let i = *order[..end].last()?;
        (&*self.fields[i].0 == name).then_some(&self.fields[i].1)
    }

    /// Rewrite the types in the record's order. This preserves
    /// field names, so the existing index and origins are still valid.
    /// Substituting a spread instead needs to merge its fields.
    fn rewritten(&self, walk: &mut Rewriting<'_>) -> Self {
        let fields = self
            .fields
            .iter()
            .map(|(name, ty)| (name.clone(), walk.apply(ty)))
            .collect();
        let spreads = self.spreads.iter().map(|ty| walk.apply(ty)).collect();
        let mut pairs = |pairs: &[(Ty, Ty)]| -> Vec<(Ty, Ty)> {
            pairs
                .iter()
                .map(|(key, ty)| (walk.apply(key), walk.apply(ty)))
                .collect()
        };
        Self {
            field_index: self.field_index.clone(),
            data_record: OnceLock::new(),
            fields,
            spreads,
            keyed: pairs(&self.keyed),
            rests: pairs(&self.rests),
            definitions: self
                .definitions
                .iter()
                .map(|(key, ty)| (key.clone(), walk.apply(ty)))
                .collect(),
            origins: self.origins.clone(),
        }
    }

    /// Copy the record only if a field changes. Preserve ordered keys,
    /// spreads, declarations and field origins in that case.
    fn widened(&self, walk: &mut Widening) -> Option<Self> {
        fn values<K: Clone>(fields: &[(K, Ty)], walk: &mut Widening) -> Option<Vec<(K, Ty)>> {
            for (at, (key, ty)) in fields.iter().enumerate() {
                if let Some(wider) = ty.widened(walk) {
                    let mut result = Vec::with_capacity(fields.len());
                    result.extend_from_slice(&fields[..at]);
                    result.push((key.clone(), wider));
                    result.extend(
                        fields[at + 1..]
                            .iter()
                            .map(|(k, v)| (k.clone(), v.widen_in(walk))),
                    );
                    return Some(result);
                }
            }
            None
        }

        let fields = values(&self.fields, walk);
        let keyed = values(&self.keyed, walk);
        let rests = values(&self.rests, walk);
        if fields.is_none() && keyed.is_none() && rests.is_none() {
            return None;
        }
        Some(
            Self::keyed(
                self.spreads.clone(),
                fields.unwrap_or_else(|| self.fields.clone()),
                keyed.unwrap_or_else(|| self.keyed.clone()),
                rests.unwrap_or_else(|| self.rests.clone()),
            )
            .carrying(self),
        )
    }

    /// The runtime shape of objects of this type: its named fields, then
    /// those whose keys are not names.
    pub fn shape(&self) -> Shape {
        Shape::new(
            self.fields
                .iter()
                .map(|(field, _)| field_name(field))
                .chain(self.keyed.iter().map(|(key, _)| key_field_name(key)))
                .collect::<Vec<_>>(),
        )
    }

    /// The named fields it describes that may be absent, as `port?: Int`:
    /// those a type for other fields whose keys are string literals takes,
    /// each with its type, in order.
    pub fn optional_fields(&self) -> Vec<(Arc<str>, Ty)> {
        let mut found = Vec::new();
        let mut seen = HashSet::new();
        for (key, value) in &self.rests {
            // Repeated applications of the same alias cannot introduce
            // another field. A key's first listing supplies its type.
            for member in key.test_members().iter() {
                if let Ty::Literal(Literal::String(name)) = member
                    && self.field(name).is_none()
                    && seen.insert(name.clone())
                {
                    found.push((name.clone(), value.clone()));
                }
            }
        }
        found
    }
}

/// The field whose key is the literal type `key`, as the runtime knows it.
pub(crate) fn key_field_name(key: &Ty) -> FieldName {
    let value = match key {
        Ty::Literal(literal) => literal.value(),
        _ => Value::None,
    };
    FieldName::keyed(gcsl2_runtime::Key::from_value(value))
}

/// A field's name, as the runtime knows it.
pub(crate) fn field_name(name: &Arc<str>) -> FieldName {
    let written = match name::display(name) {
        Cow::Borrowed(_) => name.clone(),
        Cow::Owned(quoted) => quoted.into(),
    };
    FieldName::named(name.clone(), written)
}

/// The type of a callable: its parameters, its result, and whether it is
/// ordered, and, for a generic definition, its type parameters.
///
/// Two callable types are equal whether or not either was written
/// `Thunk<R>`. See the `thunk` field.
#[derive(Clone, Debug)]
pub struct FnTy {
    /// The type parameters, which each call gives types.
    pub type_params: Vec<Arc<TypeVar>>,
    /// The parameters, in order.
    pub params: Vec<ParamTy>,
    /// The result's type.
    pub result: Ty,
    /// Whether it is ordered: written with `->`, so that a call of it may
    /// have to happen in sequence, where evaluation reaches it.
    pub ordered: bool,
    /// What a call of it can throw, if that is known. A callable type
    /// written without `throws` does not say: a callable parameter of that
    /// type throws what its argument throws, and any other value of it can
    /// throw anything.
    pub throws: Option<Arc<Throws>>,
    /// Whether it was written `Thunk<R>`, which means `(): R`. It is the
    /// same type as `(): R` in every way but one: an argument given to a
    /// parameter of it is wrapped, not evaluated, unless it is a thunk
    /// already. See the `function` module.
    pub thunk: bool,
}

impl PartialEq for FnTy {
    fn eq(&self, other: &Self) -> bool {
        self.type_params == other.type_params
            && self.params == other.params
            && self.result == other.result
            && self.ordered == other.ordered
            && self.throws == other.throws
    }
}

impl Eq for FnTy {}

/// What a call of a callable can throw.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Throws {
    /// The members of `Error` it can throw, as a union: `Never` if none,
    /// and `Error` itself if any.
    pub errors: Ty,
    /// Its callable parameters, by position, whose arguments' errors a call
    /// throws too, since the callable calls them.
    pub params: Vec<usize>,
    /// Callback dependencies across a closure boundary. An argument to
    /// the outer call can determine what a later call of its result throws.
    pub(crate) captured: Box<[Span]>,
    pub(crate) returned: Box<[(Span, usize)]>,
}

impl Throws {
    pub(crate) fn known(errors: Ty) -> Self {
        Self {
            errors,
            params: Vec::new(),
            captured: Box::default(),
            returned: Box::default(),
        }
    }

    pub(crate) fn calls_parameter(&self) -> bool {
        !self.params.is_empty() || !self.captured.is_empty()
    }

    /// Throwing nothing.
    pub fn nothing() -> Arc<Self> {
        Arc::new(Self::known(Ty::Never))
    }
}

/// A lambda checked at each call: see [`Ty::Lambda`].
#[derive(Clone, Debug)]
pub struct LambdaTy {
    /// Which lambda it is: where it is written, and the body of the
    /// program it is made in, since a lambda inside another checked at
    /// each call is made once for each of the other's instances.
    pub(crate) id: (gcsl2_diagnostics::TextRange, gcsl2_runtime::ir::BodyId),
    /// How diagnostics show it: its parameters, with the types of those
    /// that have one, as in `(a, b: Int) => …`.
    pub(crate) shown: Arc<str>,
    /// How it is called, as a test of its type can tell.
    pub(crate) shape: Arc<CallShape>,
}

impl PartialEq for LambdaTy {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl Eq for LambdaTy {}

/// A parameter of a callable.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ParamTy {
    /// Its name, if it is known: a definition's parameters have names, and
    /// a written callable type's do not.
    pub name: Option<Arc<str>>,
    /// Its type: for a rest parameter, each item's.
    pub ty: Ty,
    /// Whether it can be left out and supplied by the definition.
    pub default: bool,
    /// Whether it is `...rest`, which takes the arguments left.
    pub rest: bool,
    /// Whether it is a callable that can be stored, rather than only
    /// called.
    pub escaping: bool,
}

impl ParamTy {
    pub(crate) fn allows_position(&self, index: usize) -> bool {
        parameter_allows_position(index, self.default, self.rest)
    }

    /// A parameter of a written callable type: no name, no default.
    pub fn positional(ty: Ty) -> Self {
        Self {
            name: None,
            ty,
            default: false,
            rest: false,
            escaping: false,
        }
    }
}

pub(crate) fn parameter_allows_position(index: usize, default: bool, rest: bool) -> bool {
    !rest && (index == 0 || !default)
}

impl FnTy {
    /// `Thunk<R>`, where `result` is `R`: `(): R`, written as a thunk.
    pub(crate) fn thunk(result: Ty) -> Self {
        Self {
            type_params: Vec::new(),
            params: Vec::new(),
            result,
            ordered: false,
            throws: None,
            thunk: true,
        }
    }

    /// Whether it is `Thunk<R>` as written: written so, and still what
    /// that means.
    pub(crate) fn is_written_thunk(&self) -> bool {
        self.thunk
            && self.type_params.is_empty()
            && self.params.is_empty()
            && !self.ordered
            && self.throws.is_none()
    }

    /// Whether a callable of this type can be used where one of type
    /// `other` is expected. Parameters fit the other way round: every
    /// argument the other takes must fit this one's parameter. This one
    /// may have more parameters, if they have defaults.
    pub(crate) fn fits(&self, other: &FnTy) -> bool {
        function_fits(self, other, &mut Fitting::default())
    }

    /// How a callable of this type is called, as a test of its type can
    /// tell while the program runs.
    pub(crate) fn shape(&self) -> CallShape {
        CallShape {
            params: self
                .params
                .iter()
                .map(|param| ParamShape {
                    default: param.default,
                    rest: param.rest,
                    escaping: param.escaping,
                    call_only: param.call_only(),
                })
                .collect(),
            ordered: self.ordered,
        }
    }

    /// Whether every callable whose shape fits this type's fits this type:
    /// whether a test of a callable's shape decides whether it is of this
    /// type. It does when the parameters take `Never`, which fits every
    /// type, and the result is `Any`.
    pub(crate) fn decided_by_shape(&self) -> bool {
        self.params.iter().all(|param| param.ty == Ty::Never) && self.result == Ty::Any
    }
}

/// Whether a callable of type `mine` can be used where one of type
/// `theirs` is expected, with `fitting` telling whether one type fits
/// another. Parameters fit the other way round: every argument the other
/// takes must fit this one's parameter. This one may have more
/// parameters, if they have defaults.
fn function_fits(mine: &FnTy, theirs: &FnTy, fitting: &mut Fitting) -> bool {
    if mine.ordered && !theirs.ordered {
        return false;
    }
    if mine.params.len() < theirs.params.len() {
        return false;
    }
    let params_fit =
        mine.params
            .iter()
            .enumerate()
            .all(|(index, mine)| match theirs.params.get(index) {
                Some(theirs) => {
                    mine.rest == theirs.rest
                        && mine.escaping == theirs.escaping
                        // A caller and callee must agree on which arguments
                        // also pass state. Never can only test the shape.
                        && (mine.call_only() == theirs.call_only()
                            || matches!(theirs.ty.unfold(), Ty::Never))
                        && (theirs.name.is_none() || theirs.name == mine.name)
                        && (!theirs.default || mine.default)
                        && (!theirs.allows_position(index) || mine.allows_position(index))
                        && fitting.fits(&theirs.ty, &mine.ty)
                }
                // An extra parameter must have a default, and must not take a
                // state that a call through the other type would not give.
                None => mine.default && !mine.call_only(),
            });
    // A function converts incoming arguments to its own parameters. It
    // returns and throws the same values however the caller names it.
    params_fit
        && fitting.without_conversion(&mine.result, &theirs.result)
        && throws_fit(mine, theirs, fitting)
}

/// Whether what a callable of type `mine` throws fits what one of type
/// `theirs` may: anything, if `theirs` does not say, and otherwise only
/// errors it lists. A callable that does not say, or throws what its
/// callable parameters' arguments do, can throw anything.
fn throws_fit(mine: &FnTy, theirs: &FnTy, fitting: &mut Fitting) -> bool {
    let Some(theirs) = &theirs.throws else {
        return true;
    };
    let anything = |errors: &Ty| {
        errors.test_members().iter().any(|member| {
            matches!(member, Ty::Named(named) if matches!(named.def.kind, DefKind::Enum { .. }))
        })
    };
    match &mine.throws {
        Some(mine) if !mine.calls_parameter() => {
            fitting.without_conversion(&mine.errors, &theirs.errors)
        }
        _ => anything(&theirs.errors),
    }
}

/// A note on why a callable of type `value` does not fit `expected`.
pub(crate) fn callable_note(value: &Ty, expected: &Ty) -> Option<&'static str> {
    if let Ty::Lambda(_) = value {
        return Some(
            "its body does not decide its parameters' types, so it can only be called, or given where a callable type is written, which decides them",
        );
    }
    if has_lambda(value) {
        return Some(
            "it holds a lambda whose body does not decide its parameters' types, which can only be given a callable type by itself, not inside another value",
        );
    }
    let (Ty::Function(value), Ty::Function(expected)) = (value.unfold(), expected.unfold()) else {
        return None;
    };
    let mut pairs = value.params.iter().zip(&expected.params);
    if pairs
        .clone()
        .any(|(mine, theirs)| mine.escaping != theirs.escaping)
    {
        return Some(
            "a call-only parameter and an `escaping` one are called differently, so a callable with one does not fit a type with the other",
        );
    }
    if pairs.any(|(mine, theirs)| {
        mine.call_only() != theirs.call_only() && !matches!(theirs.ty.unfold(), Ty::Never)
    }) {
        return Some(
            "a call-only parameter runs its argument in place, so it cannot be exchanged with an ordinary value parameter",
        );
    }
    (!value.result.fits(&expected.result) && value.result.fits_converting(&expected.result))
        .then_some("passing a function leaves its result unchanged. To convert it, write the result type on the function or call it inside a lambda")
}

/// Whether a value of type `ty` can be, or hold, a lambda checked at each
/// call.
pub(crate) fn has_lambda(ty: &Ty) -> bool {
    LambdaSearch::default().visit(ty)
}

/// This diagnostic search opens aliases. Their fresh payloads can have
/// different addresses on each path, so identify a repeated application
/// by declaration and arguments. The borrowed input keeps each key alive.
#[derive(Default)]
struct LambdaSearch {
    visits: usize,
    shared: HashSet<SharedType>,
    recursive: Vec<Ty>,
}

impl LambdaSearch {
    fn visit(&mut self, ty: &Ty) -> bool {
        self.visits += 1;
        if self.visits > 32
            && let Some(key) = SharedType::for_conversion(ty)
            && !self.shared.insert(key)
        {
            return false;
        }
        match ty {
            Ty::Named(named) if named.def.is_alias() => {
                if named.def.is_recursive() {
                    if self.recursive.contains(ty) {
                        return false;
                    }
                    self.recursive.push(ty.clone());
                }
                self.visit(named.payload())
            }
            Ty::Lambda(_) => true,
            Ty::Union(members) | Ty::Tuple(members) => {
                members.iter().any(|member| self.visit(member))
            }
            Ty::List(element) => self.visit(element),
            Ty::Object(object) => object.fields().iter().any(|(_, field)| self.visit(field)),
            _ => false,
        }
    }
}

/// Inferred records and tuples can refer to the same child repeatedly.
/// The allocation identifies a branch only while it stays alive. Keep
/// temporary types alongside their keys if the walk creates new ones.
#[derive(Clone, Copy, Eq, Hash, PartialEq)]
pub(crate) enum Branch {
    Tuple(*const [Ty]),
    Union(*const [Ty]),
    Object(*const ObjectTy),
    Function(*const FnTy),
    Named(*const NamedTy),
}

impl Branch {
    /// Branches where a conversion can reuse child plans. Functions
    /// convert as one value and fixed aliases have their own index.
    pub(crate) fn shared(ty: &Ty) -> Option<Self> {
        match ty {
            Ty::Tuple(items) | Ty::Union(items) if Arc::strong_count(items) > 1 => Self::of(ty),
            Ty::Object(object) if Arc::strong_count(object) > 1 => Self::of(ty),
            Ty::Named(named) if !named.args.is_empty() && Arc::strong_count(named) > 1 => {
                Self::of(ty)
            }
            _ => None,
        }
    }

    pub(crate) fn of(ty: &Ty) -> Option<Self> {
        Some(match ty {
            Ty::Tuple(items) => Self::Tuple(Arc::as_ptr(items)),
            Ty::Union(items) => Self::Union(Arc::as_ptr(items)),
            Ty::Object(object) => Self::Object(Arc::as_ptr(object)),
            Ty::Function(function) => Self::Function(Arc::as_ptr(function)),
            Ty::Named(named) => Self::Named(Arc::as_ptr(named)),
            _ => return None,
        })
    }
}

/// Separate uses of a generic alias expand to fresh records. Within a
/// walk, the declaration and its arguments determine the expansion.
/// Keep the original type alive for the lifetime of the key. In
/// particular, two substitutions can give the same parameter different
/// bounds, so its declaration site alone is not enough.
#[derive(Eq, Hash, PartialEq)]
pub(crate) struct AppliedAlias {
    declaration: *const TypeDef,
    args: Box<[SimpleArgument]>,
}

#[derive(Eq, Hash, PartialEq)]
enum SimpleArgument {
    Builtin(std::mem::Discriminant<Ty>),
    Literal(Literal),
    Parameter(*const TypeVar),
    Declared(*const TypeDef, Box<[Self]>),
    Group(std::mem::Discriminant<Ty>, Box<[Self]>),
    Shared(Branch),
    WrappedBuiltin(std::mem::Discriminant<Ty>, std::mem::Discriminant<Ty>),
    Wrapped(std::mem::Discriminant<Ty>, *const Ty),
}

impl SimpleArgument {
    /// Freshening a name also copies the list, tuple or union enclosing
    /// it. Compare the declaration and the wrapper's ordered arguments.
    /// Limit the work spent building a key: even a small program can
    /// describe a large graph. Fall back to allocation identity beyond
    /// the budget and for records and callables with source metadata.
    fn parts(args: &[Ty], remaining: &mut usize) -> Option<Box<[Self]>> {
        *remaining = remaining.checked_sub(args.len())?;
        args.iter().map(|arg| Self::of(arg, remaining)).collect()
    }

    fn of(arg: &Ty, remaining: &mut usize) -> Option<Self> {
        let kind = std::mem::discriminant(arg);
        Some(match arg {
            Ty::Int
            | Ty::Float
            | Ty::Bool
            | Ty::String
            | Ty::None
            | Ty::Bytes
            | Ty::Range
            | Ty::Callable
            | Ty::Any
            | Ty::Never => Self::Builtin(kind),
            Ty::Literal(value) => Self::Literal(value.clone()),
            Ty::Var(var) => Self::Parameter(Arc::as_ptr(var)),
            Ty::List(inner) | Ty::Type(inner) | Ty::Exact(inner) => {
                // A common argument like List<Int> fits in the key
                // without allocating another slice just for Int.
                let child = remaining.checked_sub(1).and_then(|left| {
                    *remaining = left;
                    Self::of(inner, remaining)
                });
                match child {
                    Some(Self::Builtin(item)) => Self::WrappedBuiltin(kind, item),
                    Some(item) => Self::Group(kind, Box::new([item])),
                    None => Self::Wrapped(kind, Arc::as_ptr(inner)),
                }
            }
            Ty::Tuple(items) | Ty::Union(items) => match Self::parts(items, remaining) {
                Some(items) => Self::Group(kind, items),
                None => Self::Shared(Branch::of(arg)?),
            },
            Ty::Object(_) | Ty::Function(_) => Self::Shared(Branch::of(arg)?),
            Ty::Named(inner) if !inner.def.is_implicit() && inner.def.recursion_checked() => {
                match Self::parts(&inner.args, remaining) {
                    Some(items) => Self::Declared(Arc::as_ptr(&inner.def), items),
                    None => Self::Shared(Branch::of(arg)?),
                }
            }
            _ => return None,
        })
    }
}

impl AppliedAlias {
    pub(crate) fn of(ty: &Ty) -> Option<Self> {
        let Ty::Named(named) = ty else { return None };
        if named.args.is_empty() || !named.def.recursion_checked() || named.def.is_recursive() {
            return None;
        }
        Self::in_declaration(named)
    }

    /// A single search for a cycle can also recognise a repeated
    /// provisional alias. Its result must not escape that search: the
    /// declaration's meaning can change until validation finishes.
    pub(crate) fn in_declaration(named: &NamedTy) -> Option<Self> {
        if !matches!(named.def.kind, DefKind::Alias) {
            return None;
        }
        let mut remaining = 32;
        let args = SimpleArgument::parts(&named.args, &mut remaining)?;
        Some(Self {
            declaration: Arc::as_ptr(&named.def),
            args,
        })
    }
}

/// Questions about the syntax of a type, without unfolding aliases.
enum Part<'a> {
    Var(&'a mut dyn FnMut(&Arc<TypeVar>) -> bool),
    Capture(Span),
    Lambda,
    Use,
}

/// Most types are small. Once a walk visits enough parts to be worth
/// indexing, remember each part by its address in the borrowed graph.
/// A shared subtree can have exponentially many paths to the same field.
#[derive(Default)]
pub(crate) struct Visits {
    visits: usize,
    seen: Option<HashSet<*const Ty>>,
}

impl Visits {
    pub(crate) fn repeated(&mut self, ty: &Ty) -> bool {
        self.visits += 1;
        self.visits > 32
            && matches!(
                ty,
                Ty::Object(_) | Ty::Function(_) | Ty::Tuple(_) | Ty::Union(_) | Ty::Named(_)
            )
            && !self.seen.get_or_insert_default().insert(ty)
    }
}

struct Search<'a> {
    part: Part<'a>,
    visits: Visits,
}

impl<'a> Search<'a> {
    fn new(part: Part<'a>) -> Self {
        Self {
            part,
            visits: Visits::default(),
        }
    }

    fn in_type(&mut self, ty: &Ty) -> bool {
        if self.visits.repeated(ty) {
            return false;
        }
        match ty {
            Ty::Var(var) => match &mut self.part {
                Part::Var(found) => found(var),
                _ => false,
            },
            Ty::Lambda(_) => matches!(self.part, Part::Lambda),
            Ty::Named(named) => match self.part {
                Part::Use => !named.def.is_implicit(),
                _ => named.args.iter().any(|arg| self.in_type(arg)),
            },
            Ty::List(inner) | Ty::Type(inner) | Ty::Exact(inner) => self.in_type(inner),
            Ty::Tuple(items) | Ty::Union(items) => items.iter().any(|item| self.in_type(item)),
            Ty::Object(object) => {
                object.fields.iter().any(|(_, ty)| self.in_type(ty))
                    || (matches!(self.part, Part::Capture(_))
                        && object.definitions.iter().any(|(_, ty)| self.in_type(ty)))
                    || object.spreads.iter().any(|spread| self.in_type(spread))
                    || object
                        .keyed
                        .iter()
                        .chain(&object.rests)
                        .any(|(key, ty)| self.in_type(key) || self.in_type(ty))
            }
            Ty::Function(function) => {
                if let Part::Capture(at) = self.part
                    && function
                        .throws
                        .as_ref()
                        .is_some_and(|t| t.captured.contains(&at))
                {
                    return true;
                }
                function.params.iter().any(|param| self.in_type(&param.ty))
                    || self.in_type(&function.result)
                    || (!matches!(self.part, Part::Var(_))
                        && function
                            .throws
                            .as_ref()
                            .is_some_and(|throws| self.in_type(&throws.errors)))
            }
            _ => false,
        }
    }
}

type BindCaptures<'a> = &'a dyn Fn(&Arc<Throws>) -> Arc<Throws>;

enum Rewrite<'a> {
    Substitute(&'a dyn Fn(&DeclId) -> Option<Ty>),
    Captures(BindCaptures<'a>),
    FreshUses,
}

/// The input stays borrowed and the rewrite stays fixed. Reuse a shared
/// branch within one substitution or expansion, never across expansions
/// of a recursive alias.
struct Rewriting<'a> {
    rewrite: Rewrite<'a>,
    visits: usize,
    made: Option<HashMap<Branch, Ty>>,
}

impl<'a> Rewriting<'a> {
    fn new(rewrite: Rewrite<'a>) -> Self {
        Self {
            rewrite,
            visits: 0,
            made: None,
        }
    }

    fn apply(&mut self, ty: &Ty) -> Ty {
        self.visits += 1;
        if let Some(made) = &self.made
            && let Some(key) = Branch::of(ty)
            && let Some(known) = made.get(&key)
        {
            return known.clone();
        }
        let result = match self.rewrite {
            Rewrite::Substitute(replacement) => ty.substitute_parts(replacement, self),
            Rewrite::FreshUses if !ty.holds_uses() => ty.clone(),
            Rewrite::FreshUses => ty.copy_parts(self, None),
            Rewrite::Captures(bind) => ty.copy_parts(self, Some(bind)),
        };
        if self.visits > 32
            && let Some(key) = Branch::of(ty)
        {
            self.made
                .get_or_insert_default()
                .insert(key, result.clone());
        }
        result
    }
}

/// Local to one widening. No declaration or provisional answer is kept
/// while the rest of the block's declarations are being resolved.
#[derive(Default)]
struct Widening {
    aliases: HashMap<SharedType, Option<Ty>>,
    objects: Option<HashMap<*const ObjectTy, Option<Ty>>>,
    references: crate::named::References,
}

/// A key for two declarations in a single walk of their fields. The
/// owning types keep both declarations alive throughout the walk.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct AliasPair(*const TypeDef, *const TypeDef);

impl AliasPair {
    pub(crate) fn of(left: &Ty, right: &Ty) -> Option<Self> {
        Some(Self(left.fixed_alias()?, right.fixed_alias()?))
    }
}

/// Comparing types for a possible equality or overlapping `impl`s
/// follows the same aliases and fields. The questions differ at the
/// leaves: an integer can equal a float but takes different methods.
pub(crate) struct Overlap {
    members: fn(&Ty, &Ty, &mut Self) -> bool,
    active: Vec<(Ty, Ty)>,
    // A lookup can construct a temporary field type. Retain both inputs
    // so that their addresses cannot be recycled during the comparison.
    complete: Option<HashMap<(SharedType, SharedType), (Ty, Ty)>>,
    cutoffs: usize,
}

impl Overlap {
    pub(crate) fn new(members: fn(&Ty, &Ty, &mut Self) -> bool) -> Self {
        Self {
            members,
            active: Vec::new(),
            complete: None,
            cutoffs: 0,
        }
    }

    /// A parameter can recur through a field of its bound, just as
    /// an alias can through a field of its payload. Assume a repeated
    /// pair can overlap so the other fields can still rule it out.
    pub(crate) fn check(&mut self, left: &Ty, right: &Ty) -> bool {
        let unfolds = |ty: &Ty| matches!(ty, Ty::Named(_) | Ty::Union(_) | Ty::Var(_));
        let tracked = unfolds(left) || unfolds(right);
        if tracked {
            let pair = (left.clone(), right.clone());
            if self.active.contains(&pair) {
                self.cutoffs += 1;
                return true;
            }
            self.active.push(pair);
        }
        let (mine, theirs) = (left.test_members(), right.test_members());
        let may = mine
            .iter()
            .any(|a| theirs.iter().any(|b| (self.members)(a, b, self)));
        if tracked {
            self.active.pop();
        }
        may
    }

    /// Only a positive answer reached without relying on an assumption
    /// can be reused on another path.
    pub(crate) fn fields(&mut self, left: &Ty, right: &Ty) -> bool {
        let Some(pair) = SharedType::for_comparison(left).zip(SharedType::for_comparison(right))
        else {
            return self.check(left, right);
        };
        if self
            .complete
            .as_ref()
            .is_some_and(|pairs| pairs.contains_key(&pair))
        {
            return true;
        }
        let before = self.cutoffs;
        let may = self.check(left, right);
        if may && self.cutoffs == before {
            self.complete
                .get_or_insert_default()
                .insert(pair, (left.clone(), right.clone()));
        }
        may
    }
}

/// Which occurrences of a repeated alias application contribute members.
#[derive(Clone, Copy, PartialEq, Eq)]
enum AliasPaths {
    All,
    First,
    Last,
}

impl Ty {
    /// The empty object's type, `{}`.
    pub fn empty_object() -> Self {
        Ty::Object(Arc::new(ObjectTy::new(Vec::new())))
    }

    /// The type's members: those of a union, or the type itself. `Never`
    /// has none. An alias's are those of the type it names, and a member
    /// of a union that is an alias is replaced by its own members.
    pub fn members(&self) -> Cow<'_, [Ty]> {
        self.flattened(AliasPaths::All)
    }

    /// Whether `members()` would produce at least two alternatives,
    /// including repeated aliases but excluding `Never`. Avoid expanding
    /// the entire union just to choose the wording of a diagnostic.
    pub(crate) fn has_multiple_members(&self) -> bool {
        fn count(ty: &Ty, counts: &mut HashMap<SharedType, u8>) -> u8 {
            let members = match ty.unfold() {
                Ty::Union(members) => members,
                Ty::Never => return 0,
                _ => return 1,
            };
            let key = SharedType::alias(ty);
            if let Some(count) = key.as_ref().and_then(|key| counts.get(key)) {
                return *count;
            }
            let mut total = 0;
            for member in members.iter() {
                total += count(member, counts);
                if total >= 2 {
                    return 2;
                }
            }
            // Only empty and singleton expansions can be visited again.
            if let Some(key) = key {
                counts.insert(key, total);
            }
            total
        }
        count(self, &mut HashMap::new()) >= 2
    }

    /// For questions answered by testing any or all of the alternatives.
    /// Expanding the very same alias application again cannot change the
    /// answer. Keep first appearances in order so a lazy test still looks
    /// at exactly the fields it needs. Use members() whenever the number
    /// or positions of the alternatives matter.
    pub(crate) fn test_members(&self) -> Cow<'_, [Ty]> {
        self.flattened(AliasPaths::First)
    }

    /// Like `test_members` for a stack consumed from the end. Inference
    /// sees `A | B | A` as `A` then `B`, so keep the last expansion of
    /// each alias in its original place.
    pub(crate) fn last_members(&self) -> Cow<'_, [Ty]> {
        self.flattened(AliasPaths::Last)
    }

    fn flattened(&self, paths: AliasPaths) -> Cow<'_, [Ty]> {
        match self.unfold() {
            union @ Ty::Union(members) => {
                let flat = members.iter().all(|member| match member {
                    Ty::Never | Ty::Union(_) => false,
                    Ty::Named(named) => !named.def.is_alias(),
                    _ => true,
                });
                if flat {
                    return Cow::Borrowed(members);
                }
                let mut flat = Vec::with_capacity(members.len());
                let mut seen = (paths != AliasPaths::All).then(HashSet::new);
                let reverse = paths == AliasPaths::Last;
                union.add_members(&mut flat, &mut seen, reverse);
                if reverse {
                    flat.reverse();
                }
                Cow::Owned(flat)
            }
            Ty::Never => Cow::Borrowed(&[]),
            other => Cow::Borrowed(std::slice::from_ref(other)),
        }
    }

    fn add_members(
        &self,
        flat: &mut Vec<Ty>,
        seen: &mut Option<HashSet<SharedType>>,
        reverse: bool,
    ) {
        // The borrowed union keeps each use and its payload alive.
        if let Some(seen) = seen
            && let Some(key) = SharedType::alias(self)
            && !seen.insert(key)
        {
            return;
        }
        match self.unfold() {
            Ty::Union(members) => {
                let add = |member: &Ty| member.add_members(flat, seen, reverse);
                if reverse {
                    members.iter().rev().for_each(add);
                } else {
                    members.iter().for_each(add);
                }
            }
            Ty::Never => {}
            other => flat.push(other.clone()),
        }
    }

    /// A nonrecursive alias whose declaration alone determines its
    /// expansion. This key is for a single walk while the declarations
    /// are alive. Two checks can declare different types at the same
    /// source location.
    pub(crate) fn fixed_alias(&self) -> Option<*const TypeDef> {
        let Ty::Named(named) = self else { return None };
        (matches!(named.def.kind, DefKind::Alias)
            && named.def.params.is_empty()
            && !named.def.is_recursive())
        .then(|| Arc::as_ptr(&named.def))
    }

    /// The type an alias names, however many aliases lead to it; any
    /// other type, itself.
    pub fn unfold(&self) -> &Ty {
        let mut ty = self;
        // An alias that names itself is reported where it is declared, and
        // means an error from then on, so this ends.
        while let Ty::Named(named) = ty
            && named.def.is_alias()
        {
            ty = named.payload();
        }
        ty
    }

    /// The type as operations on its values see it: an alias as the type
    /// it names, a distinct type or a member as its payload, an enum as
    /// its bound, and a type parameter as its bound. A `Version` is a
    /// `String` to `+`.
    pub fn operational(&self) -> Ty {
        self.operational_in(&mut None)
    }

    fn operational_in(&self, resolved: &mut Option<HashMap<SharedType, Ty>>) -> Ty {
        match self.unfold() {
            Ty::Named(named) => named.payload().operational_in(resolved),
            Ty::Var(var) => var.bound().operational_in(resolved),
            Ty::Union(members) => {
                // Preserve each union's order and simplification point.
                // Reusing the result of an alias does not drop any
                // member from the union that mentions it.
                let key = SharedType::alias(self);
                if let Some(key) = &key
                    && let Some(ty) = resolved.as_ref().and_then(|map| map.get(key))
                {
                    return ty.clone();
                }
                let ty = Ty::union(members.iter().map(|member| member.operational_in(resolved)));
                if let Some(key) = key {
                    resolved.get_or_insert_default().insert(key, ty.clone());
                }
                ty
            }
            other => other.clone(),
        }
    }

    /// The type with each type parameter in `map`, by its identity,
    /// replaced by the type it maps to.
    pub fn substitute(&self, map: &HashMap<DeclId, Ty>) -> Ty {
        self.substitute_with(&|id| map.get(id).cloned())
    }

    /// Look up a replacement only when its parameter is reached. In
    /// particular, a method need not construct a widened `This` for
    /// every field of its receiver if its signature never uses it.
    pub(crate) fn substitute_with(&self, replacement: &dyn Fn(&DeclId) -> Option<Ty>) -> Ty {
        Rewriting::new(Rewrite::Substitute(replacement)).apply(self)
    }

    fn substitute_parts(
        &self,
        replacement: &dyn Fn(&DeclId) -> Option<Ty>,
        walk: &mut Rewriting<'_>,
    ) -> Ty {
        let mut each = |ty: &Ty| walk.apply(ty);
        match self {
            Ty::Var(var) => replacement(&var.id).unwrap_or_else(|| self.clone()),
            Ty::List(element) => Ty::List(Arc::new(each(element))),
            Ty::Tuple(items) => Ty::Tuple(items.iter().map(each).collect()),
            Ty::Object(object) if object.spreads.is_empty() => {
                Ty::Object(Arc::new(object.rewritten(walk)))
            }
            Ty::Object(object) => {
                let fields: Vec<(Arc<str>, Ty)> = object
                    .fields
                    .iter()
                    .map(|(name, ty)| (name.clone(), each(ty)))
                    .collect();
                // A spread of a parameter given a type becomes that type's
                // fields.
                let mut result = Ty::Object(Arc::new(ObjectTy::new(Vec::new())));
                let mut spreads = Vec::new();
                for spread in &object.spreads {
                    match each(spread) {
                        var @ Ty::Var(_) => spreads.push(var),
                        given => result = spread_into(&result, &given),
                    }
                }
                let base = Ty::Object(Arc::new(ObjectTy::spreading(spreads, Vec::new())));
                let combined = spread_into(&base, &result);
                let mut pairs = |pairs: &[(Ty, Ty)]| -> Vec<(Ty, Ty)> {
                    pairs
                        .iter()
                        .map(|(key, ty)| (each(key), each(ty)))
                        .collect()
                };
                let listed = ObjectTy::keyed(
                    Vec::new(),
                    fields,
                    pairs(&object.keyed),
                    pairs(&object.rests),
                )
                .carrying(object);
                // The definitions its block declared, which its objects
                // hold: not those of a spread parameter's value.
                let definitions: Vec<(Arc<str>, Ty)> = object
                    .definitions
                    .iter()
                    .map(|(key, ty)| (key.clone(), each(ty)))
                    .collect();
                let made = spread_into(&combined, &Ty::Object(Arc::new(listed)));
                if definitions.is_empty() {
                    return made;
                }
                Ty::union(made.members().iter().map(|member| match member {
                    Ty::Object(made) => Ty::Object(Arc::new(
                        (**made).clone().with_definitions(definitions.clone()),
                    )),
                    other => other.clone(),
                }))
            }
            Ty::Function(function) => Ty::Function(Arc::new(FnTy {
                type_params: function.type_params.clone(),
                params: function
                    .params
                    .iter()
                    .map(|param| {
                        let ty = each(&param.ty);
                        // A parameter written as a type parameter is given
                        // its argument as a value, whatever it stands for:
                        // a callable it stands for is not call-only, so a
                        // lambda given for it takes no state.
                        let escaping =
                            param.escaping || (ty.is_callback() && !param.ty.is_callback());
                        ParamTy {
                            ty,
                            escaping,
                            ..param.clone()
                        }
                    })
                    .collect(),
                result: each(&function.result),
                ordered: function.ordered,
                throws: function.throws.clone(),
                thunk: function.thunk,
            })),
            Ty::Union(members) => Ty::written_union(members.iter().map(each)),
            Ty::Named(named) if !named.args.is_empty() => Ty::Named(Arc::new(NamedTy::new(
                named.def.clone(),
                named.args.iter().map(each).collect(),
            ))),
            Ty::Type(inner) => Ty::Type(Arc::new(each(inner))),
            Ty::Exact(inner) => Ty::Exact(Arc::new(each(inner))),
            _ => self.clone(),
        }
    }

    /// The same type, with each use of a declared type in it made anew,
    /// with its meaning not yet worked out: for a meaning a use keeps,
    /// which must not hold a use made before it. See
    /// [`NamedTy::payload`]. A member of an implicit enum is kept as it
    /// is: its fields were given when it was made, so it holds only what
    /// was made before it, and never a use made after it.
    pub(crate) fn with_fresh_uses(&self) -> Ty {
        Rewriting::new(Rewrite::FreshUses).apply(self)
    }

    pub(crate) fn captures(&self, param: Span) -> bool {
        Search::new(Part::Capture(param)).in_type(self)
    }

    /// Specialize callbacks in an inferred result, including closures
    /// inside records and tuples. Preserve sharing within this call.
    pub(crate) fn bind_captures(&self, bind: BindCaptures<'_>) -> Ty {
        Rewriting::new(Rewrite::Captures(bind)).apply(self)
    }

    fn copy_parts(&self, walk: &mut Rewriting<'_>, bind: Option<BindCaptures<'_>>) -> Ty {
        let mut each = |ty: &Ty| walk.apply(ty);
        match self {
            Ty::Named(named) if !named.def.is_implicit() => Ty::Named(Arc::new(NamedTy {
                def: named.def.clone(),
                args: named.args.iter().map(each).collect(),
                expanded: OnceLock::new(),
                origin: named.origin,
            })),
            Ty::List(element) => Ty::List(Arc::new(each(element))),
            Ty::Tuple(items) => Ty::Tuple(items.iter().map(each).collect()),
            Ty::Union(members) => Ty::Union(members.iter().map(each).collect()),
            Ty::Object(object) => Ty::Object(Arc::new(object.rewritten(walk))),
            Ty::Function(function) => Ty::Function(Arc::new(FnTy {
                type_params: function.type_params.clone(),
                params: function
                    .params
                    .iter()
                    .map(|param| ParamTy {
                        ty: each(&param.ty),
                        ..param.clone()
                    })
                    .collect(),
                result: each(&function.result),
                ordered: function.ordered,
                throws: function.throws.as_ref().map(|throws| {
                    if let Some(bind) = bind {
                        return bind(throws);
                    }
                    Arc::new(Throws {
                        errors: each(&throws.errors),
                        ..(**throws).clone()
                    })
                }),
                thunk: function.thunk,
            })),
            Ty::Type(inner) => Ty::Type(Arc::new(each(inner))),
            Ty::Exact(inner) => Ty::Exact(Arc::new(each(inner))),
            _ => self.clone(),
        }
    }

    /// This type with each type parameter in it, but in a declared type's
    /// meaning, replaced by `Any`.
    pub(crate) fn vars_as_any(&self) -> Ty {
        self.substitute_with(&|_| Some(Ty::Any))
    }

    /// A signature may also mention variables from an enclosing function
    /// or impl. Follow each bound once, erasing variables within it so
    /// that a recursive constraint such as `T: Add<T, T>` stops.
    pub(crate) fn vars_as_bounds(&self) -> Ty {
        let mut bounds = HashMap::new();
        self.any_var(|var| {
            bounds
                .entry(var.id.clone())
                .or_insert_with(|| var.bound().vars_as_any());
            false
        });
        self.substitute(&bounds)
    }

    /// Visit type parameters outside declared meanings until one matches.
    pub(crate) fn any_var(&self, mut found: impl FnMut(&Arc<TypeVar>) -> bool) -> bool {
        Search::new(Part::Var(&mut found)).in_type(self)
    }

    /// Whether this type holds a type parameter outside a declared type's meaning.
    pub(crate) fn holds_var(&self) -> bool {
        self.any_var(|_| true)
    }

    /// Whether this type names a lambda checked at each call, anywhere in
    /// it but a declared type's meaning.
    pub(crate) fn mentions_lambda(&self) -> bool {
        Search::new(Part::Lambda).in_type(self)
    }

    /// Whether this type holds a use of a declared type that
    /// [`with_fresh_uses`](Self::with_fresh_uses) makes anew.
    fn holds_uses(&self) -> bool {
        Search::new(Part::Use).in_type(self)
    }

    /// Whether every value of this type is a value of `other`. An error
    /// fits anything, and anything fits an error.
    pub fn fits(&self, other: &Ty) -> bool {
        self.fits_in(other, false, false)
    }

    /// Whether every value of this type is a value of `other` once an
    /// integer where a float is expected is converted to one.
    pub fn fits_converting(&self, other: &Ty) -> bool {
        self.fits_in(other, false, true)
    }

    /// Whether every value of this type is a value of `other`, where an
    /// object only fits an object type with the same fields: whether a
    /// union can drop this member in favor of `other` without losing what
    /// tells its members apart.
    pub fn fits_strictly(&self, other: &Ty) -> bool {
        self.fits_in(other, true, false)
    }

    /// Whether this type and `other` have the same values.
    pub fn same_as(&self, other: &Ty) -> bool {
        self.fits(other) && other.fits(self)
    }

    fn fits_in(&self, other: &Ty, strict: bool, convert: bool) -> bool {
        Fitting {
            strict,
            convert,
            ..Fitting::default()
        }
        .fits(self, other)
    }

    /// The type with its literal types widened to their bases, keeping its
    /// tuples, as a type worked out from a value is when something is to be
    /// given to it: `1 | 2` becomes `Int`, and `[1, "a"]` becomes
    /// `[Int, String]`. An object is widened as [`widen`](Self::widen)
    /// widens it.
    pub(crate) fn widen_literals(&self) -> Ty {
        match self {
            Ty::Literal(literal) => literal.base(),
            Ty::List(element) => Ty::List(Arc::new(element.widen_literals())),
            Ty::Tuple(items) => Ty::Tuple(items.iter().map(Ty::widen_literals).collect()),
            Ty::Union(members) => Ty::union(members.iter().map(Ty::widen_literals)),
            Ty::Object(_) => self.widen(),
            _ => self.clone(),
        }
    }

    /// The type with its literal types widened to their bases, as a value
    /// that is meant to change has: `1` becomes `Int`, `{ kind: "git" }`
    /// becomes `{ kind: String }`, and a tuple becomes a list.
    pub fn widen(&self) -> Ty {
        self.widening().unwrap_or_else(|| self.clone())
    }

    /// A replacement for this type when it needs widening. Tools can
    /// reuse the displayed type when this returns no replacement.
    pub(crate) fn widening(&self) -> Option<Ty> {
        self.widened(&mut Widening::default())
    }

    fn widen_in(&self, walk: &mut Widening) -> Ty {
        self.widened(walk).unwrap_or_else(|| self.clone())
    }

    /// Return no replacement when the original can be shared. In particular,
    /// widening a directory's methods needn't copy every signature and its
    /// parameters when their results already have the required type.
    ///
    /// Within this walk, remember how each alias application widened.
    /// Two fields can name the same alias at every level, so expanding
    /// each use separately would make a tree of a graph, even when the
    /// only literal that widens is at the bottom.
    /// The input, including the payload each use owns, keeps the
    /// declarations and argument identities alive throughout the walk.
    fn widened(&self, walk: &mut Widening) -> Option<Ty> {
        Some(match self {
            // An alias keeps its name unless what it names widens. One that
            // refers to itself is kept as it is, and so is a trait, whose
            // meaning holds no literal types worth widening.
            Ty::Named(named) if named.def.is_alias() => {
                let key = SharedType::alias(self);
                if let Some(widened) = key.as_ref().and_then(|key| walk.aliases.get(key)) {
                    return widened.clone();
                }
                if named.def.is_trait() || named.def.recursive_when_widening(&mut walk.references) {
                    return None;
                }
                let payload = named.payload();
                let replacement = payload.widened(walk).filter(|ty| ty != payload);
                if let Some(key) = key
                    && !matches!(payload, Ty::Error)
                {
                    walk.aliases.insert(key, replacement.clone());
                }
                return replacement;
            }
            Ty::Exact(inner) => Ty::Type(inner.clone()),
            Ty::Literal(literal) => literal.base(),
            Ty::List(element) => Ty::List(Arc::new(element.widened(walk)?)),
            Ty::Tuple(items) => Ty::List(Arc::new(Ty::union(
                items.iter().map(|ty| ty.widen_in(walk)),
            ))),
            Ty::Object(object) => {
                // A repeated binding can share a whole record without
                // naming an alias. Its allocation lives in the input.
                let address = Arc::as_ptr(object);
                if let Some(result) = walk.objects.as_ref().and_then(|seen| seen.get(&address)) {
                    return result.clone();
                }
                let widened = object.widened(walk).map(|row| Ty::Object(Arc::new(row)));
                if Arc::strong_count(object) > 1 {
                    walk.objects
                        .get_or_insert_default()
                        .insert(address, widened.clone());
                }
                return widened;
            }
            Ty::Union(members) => Ty::union(members.iter().map(|ty| ty.widen_in(walk))),
            // A callable's result widens too: `() => 1` stands for callables
            // that give an `Int`.
            Ty::Function(function) => Ty::Function(Arc::new(FnTy {
                result: function.result.widened(walk)?,
                ..(**function).clone()
            })),
            _ => return None,
        })
    }

    /// The type of every item of a list of this type, if it is a list
    /// type or a tuple type: for a tuple, the union of its items' types.
    pub fn element(&self) -> Option<Ty> {
        match self.unfold() {
            Ty::Named(_) | Ty::Var(_) => self.operational().element(),
            Ty::List(element) => Some((**element).clone()),
            Ty::Tuple(items) => Some(Ty::union(items.iter().cloned())),
            _ => None,
        }
    }

    /// Whether built-in list operations apply, without joining tuple items.
    pub(crate) fn is_list(&self) -> bool {
        let operational = self.operational();
        let members = operational.members();
        !members.is_empty()
            && members
                .iter()
                .all(|member| matches!(member, Ty::List(_) | Ty::Tuple(_)))
    }

    /// The type as a list type, if every value of it is a list: its
    /// element type is the union of the members' items. A tuple's literal
    /// types are kept.
    pub fn as_list(&self) -> Option<Ty> {
        let operational = self.operational();
        if let Ty::Tuple(_) = operational {
            return operational.element();
        }
        let elements: Option<Vec<Ty>> = operational.members().iter().map(Ty::element).collect();
        let elements = elements?;
        (!elements.is_empty()).then(|| Ty::union(elements))
    }

    /// The type as one object type, if every value of it is an object with
    /// the same fields in the same order: an object type, or a union of
    /// them, whose fields then have the union of the members' types. So
    /// the value of `if c { { kind = "git" } } else { { kind = "tar" } }`
    /// has a field `kind` of type `"git" | "tar"`, at the same place in
    /// either object.
    pub fn as_object(&self) -> Option<Arc<ObjectTy>> {
        match self.unfold() {
            Ty::Named(_) | Ty::Var(_) => self.operational().as_object(),
            Ty::Object(object) => Some(object.clone()),
            Ty::Union(members) => {
                let objects: Vec<&ObjectTy> = members
                    .iter()
                    .map(|member| match member {
                        Ty::Object(object) => Some(&**object),
                        _ => None,
                    })
                    .collect::<Option<_>>()?;
                let first = objects.first()?;
                let same_names = objects.iter().all(|object| {
                    object.fields.len() == first.fields.len()
                        && object
                            .fields
                            .iter()
                            .zip(&first.fields)
                            .all(|((a, _), (b, _))| a == b)
                        && object.spreads == first.spreads
                        && object.rests == first.rests
                        && object.keyed.len() == first.keyed.len()
                        && object
                            .keyed
                            .iter()
                            .zip(&first.keyed)
                            .all(|((a, _), (b, _))| a == b)
                });
                if !same_names {
                    return None;
                }
                let fields = first
                    .fields
                    .iter()
                    .enumerate()
                    .map(|(index, (name, _))| {
                        let ty =
                            Ty::union(objects.iter().map(|object| object.fields[index].1.clone()));
                        (name.clone(), ty)
                    })
                    .collect();
                let keyed = first
                    .keyed
                    .iter()
                    .enumerate()
                    .map(|(index, (key, _))| {
                        let ty =
                            Ty::union(objects.iter().map(|object| object.keyed[index].1.clone()));
                        (key.clone(), ty)
                    })
                    .collect();
                let origins = merge_origins(objects.iter().filter_map(|object| object.origins()));
                // The definitions every object holds, of the same type.
                let definitions = first
                    .definitions
                    .iter()
                    .filter(|(key, ty)| {
                        objects
                            .iter()
                            .all(|object| object.definition(key) == Some(ty))
                    })
                    .cloned()
                    .collect();
                Some(Arc::new(
                    ObjectTy::keyed(first.spreads.clone(), fields, keyed, first.rests.clone())
                        .with_definitions(definitions)
                        .with_origins(origins),
                ))
            }
            _ => None,
        }
    }

    /// Whether every value of this type is an object.
    pub fn is_object(&self) -> bool {
        let operational = self.operational();
        !operational.members().is_empty()
            && operational
                .members()
                .iter()
                .all(|member| matches!(member, Ty::Object(_)))
    }

    /// The type of field `name` of a value of this type, if every value of
    /// it is an object with that field: the union of the members' types
    /// for it.
    pub fn field(&self, name: &str) -> Option<Ty> {
        Self::field_of(&self.operational().members(), name)
    }

    /// As [`Self::field`], with the operational members already available
    /// to a caller listing multiple fields of one receiver.
    pub(crate) fn field_of(members: &[Ty], name: &str) -> Option<Ty> {
        if members.is_empty() || !members.iter().all(|ty| matches!(ty, Ty::Object(_))) {
            return None;
        }
        let types: Option<Vec<Ty>> = members
            .iter()
            .map(|member| match member {
                Ty::Object(object) => object.lookup(name),
                _ => None,
            })
            .collect();
        Some(Ty::union(types?))
    }

    /// Where the field `name` of a value of this type could have been
    /// written, as far as its object types say, in order: for a union,
    /// where each member that has it could have; for a named type, where
    /// its payload's could have; for a type parameter, where its bound's.
    /// A field an object type lists without saying where is nowhere.
    pub fn field_origins(&self, name: &str) -> Vec<crate::facts::SymbolKey> {
        fn add(
            ty: &Ty,
            name: &str,
            found: &mut Vec<crate::facts::SymbolKey>,
            seen: &mut HashMap<SharedType, usize>,
            depth: usize,
        ) {
            // Aliases that name each other without end are reported where
            // they are declared.
            if depth > 32 {
                return;
            }
            // The result is a set. An alias reached by a shorter route
            // can still expose origins beyond the first visit's cutoff.
            if let Ty::Named(named) = ty
                && matches!(named.payload(), Ty::Union(_))
                && let Some(key) = SharedType::alias(ty)
            {
                let shallowest = seen.entry(key).or_insert(usize::MAX);
                if *shallowest <= depth {
                    return;
                }
                *shallowest = depth;
            }
            match ty {
                Ty::Object(object) => match object.field_origins(name) {
                    Some(places) => found.extend(places.iter().cloned()),
                    None if object.field(name).is_none() => {
                        for spread in object.spreads.iter().rev() {
                            add(spread, name, found, seen, depth + 1);
                        }
                    }
                    None => {}
                },
                Ty::Union(members) => {
                    for member in members.iter() {
                        add(member, name, found, seen, depth + 1);
                    }
                }
                Ty::Named(named) => add(named.payload(), name, found, seen, depth + 1),
                Ty::Var(var) => add(&var.bound(), name, found, seen, depth + 1),
                _ => {}
            }
        }
        let mut found = Vec::new();
        add(self, name, &mut found, &mut HashMap::new(), 0);
        found.sort();
        found.dedup();
        found
    }

    /// Whether some value is of both types, as far as `==` is concerned:
    /// literal types are widened, and an `Int` can equal a `Float`.
    pub fn may_equal(&self, other: &Ty) -> bool {
        Overlap::new(members_may_equal).check(self, other)
    }

    /// The kind of number every value of this type is, if they are all
    /// numbers of one kind.
    pub(crate) fn num_kind(&self) -> Option<NumKind> {
        match self.operational().widen() {
            Ty::Int => Some(NumKind::Int),
            Ty::Float => Some(NumKind::Float),
            _ => None,
        }
    }

    /// Whether every value of this type is a string.
    pub(crate) fn is_string(&self) -> bool {
        self.operational().widen() == Ty::String
    }

    /// Whether every value of this type is a boolean.
    pub(crate) fn is_bool(&self) -> bool {
        self.operational().widen() == Ty::Bool
    }

    /// The runtime tests that tell whether a value is of this type, by its
    /// kind alone: it is if any test passes. `None` for `Any`, which every
    /// value passes.
    pub(crate) fn tests(&self) -> Option<Vec<TypeTest>> {
        let mut tests = Vec::new();
        for member in self.test_members().iter() {
            tests.push(match member {
                Ty::Int => TypeTest::Int,
                Ty::Float => TypeTest::Float,
                Ty::Bool => TypeTest::Bool,
                Ty::String => TypeTest::String,
                Ty::None => TypeTest::None,
                Ty::Literal(literal) => TypeTest::Literal(literal.value()),
                Ty::List(_) | Ty::Tuple(_) => TypeTest::List,
                Ty::Range => TypeTest::Range,
                Ty::Bytes => TypeTest::Bytes,
                Ty::Object(_) => TypeTest::Object,
                Ty::Callable => TypeTest::AnyCallable,
                Ty::Function(function) => TypeTest::Callable(Arc::new(function.shape())),
                Ty::Lambda(lambda) => TypeTest::Callable(lambda.shape.clone()),
                Ty::Named(named) => named.mark_test(),
                // Reported before a test is made: see
                // `Checker::report_indistinct`.
                Ty::Var(_) | Ty::Type(_) | Ty::Exact(_) => return None,
                Ty::Any => return None,
                // An invalid alias has already been diagnosed at its
                // declaration. It adds no test during error recovery.
                Ty::Error => continue,
                Ty::Union(_) | Ty::Never => {
                    unreachable!("a union's members are none of these")
                }
            });
        }
        Some(tests)
    }

    /// The type with an article, as diagnostics mention it. A literal type
    /// is described by its base, which says more to a reader.
    pub(crate) fn with_article(&self) -> String {
        match self {
            Ty::Int => "an `Int`".to_owned(),
            Ty::Float => "a `Float`".to_owned(),
            Ty::Bool => "a `Bool`".to_owned(),
            Ty::String => "a `String`".to_owned(),
            Ty::None => "`none`".to_owned(),
            Ty::Literal(literal) => literal.base().with_article(),
            Ty::List(_) | Ty::Tuple(_) => format!("a list, `{self}`"),
            Ty::Range => "a range".to_owned(),
            Ty::Bytes => "`Bytes`".to_owned(),
            Ty::Object(_) => format!("an object, `{self}`"),
            Ty::Callable => "a callable".to_owned(),
            Ty::Function(_) => format!("a function, `{self}`"),
            Ty::Lambda(_) => format!("a lambda checked at each call, `{self}`"),
            Ty::Union(_) => match self.widen() {
                widened @ Ty::Union(_) => format!("`{widened}`"),
                widened => widened.with_article(),
            },
            Ty::Any => "`Any`".to_owned(),
            Ty::Never => "`Never`".to_owned(),
            Ty::Error => "an error".to_owned(),
            Ty::Named(_) | Ty::Var(_) => {
                let shown = self.to_string();
                format!("{} `{shown}`", article(&shown))
            }
            Ty::Type(_) => format!("a type, `{self}`"),
            Ty::Exact(inner) => format!("the type `{inner}`"),
        }
    }
}

/// A field's identity within one walk. The inputs must stay alive until
/// the walk finishes. Separate uses of an alias expand to fresh payloads,
/// so identify the expansion by its declaration and known arguments.
#[derive(Eq, PartialEq, Hash)]
pub(crate) enum SharedType {
    Alias(*const TypeDef),
    Applied(AppliedAlias),
    Inferred(Branch),
}

impl SharedType {
    fn alias(ty: &Ty) -> Option<Self> {
        ty.fixed_alias()
            .map(Self::Alias)
            .or_else(|| AppliedAlias::of(ty).map(Self::Applied))
    }

    /// Merging retains only the inputs' own records and declarations.
    pub(crate) fn for_merge(ty: &Ty) -> Option<Self> {
        match ty {
            Ty::Object(object) => Some(Self::Inferred(Branch::Object(Arc::as_ptr(object)))),
            _ => ty.fixed_alias().map(Self::Alias),
        }
    }

    /// Comparisons and conversions keep temporary applications alive too.
    fn for_comparison(ty: &Ty) -> Option<Self> {
        Self::for_merge(ty).or_else(|| AppliedAlias::of(ty).map(Self::Applied))
    }

    pub(crate) fn for_conversion(ty: &Ty) -> Option<Self> {
        Self::alias(ty).or_else(|| Branch::shared(ty).map(Self::Inferred))
    }
}

/// Only repeated fields or union alternatives need an index. The other
/// side of a union comparison can be anything, including a literal or a
/// type parameter with a particular bound.
#[derive(Eq, Hash, PartialEq)]
enum FitPart {
    Shared(SharedType),
    Other(SimpleArgument),
    Lambda(*const LambdaTy),
}

impl FitPart {
    /// This side is fixed while a union is traversed. Its allocation
    /// already identifies a compound type, without walking any children.
    fn other(ty: &Ty) -> Option<Self> {
        if let Some(key) = Branch::of(ty) {
            return Some(Self::Shared(SharedType::Inferred(key)));
        }
        if let Ty::Lambda(lambda) = ty {
            return Some(Self::Lambda(Arc::as_ptr(lambda)));
        }
        SimpleArgument::of(ty, &mut 0).map(Self::Other)
    }
}

/// Both inputs keep the keys alive, including fields of temporary types.
type CompletedFits = HashMap<(FitPart, FitPart), (Ty, Ty, bool)>;

/// Working out whether one type fits another.
#[derive(Default)]
struct Fitting {
    /// Whether an object only fits an object type with the same fields.
    strict: bool,
    /// Whether an integer fits where a float is expected.
    convert: bool,
    /// The pairs of types that refer to themselves being compared, which
    /// are taken to fit while they are: two such types fit if nothing
    /// tells them apart.
    assumed: Vec<(Ty, Ty)>,
    /// Small written unions are cheaper to check without indexing.
    alternatives: usize,
    /// Nothing survives a change of strictness or conversion mode.
    complete: Option<CompletedFits>,
}

impl Fitting {
    /// Inferred list elements are often a union of the very records
    /// in the tuple we are checking. Recognize exact alternatives once
    /// instead of trying each record against every earlier one. A miss
    /// still needs the ordinary check for subtypes and conversions.
    fn all_fit(items: &[Ty], target: &Ty, mut fits: impl FnMut(&Ty) -> bool) -> bool {
        fn exact(ty: &Ty) -> Option<FitPart> {
            // Aliases and unions can unfold before choosing an alternative.
            match ty {
                Ty::Named(_) | Ty::Union(_) => None,
                _ => FitPart::other(ty),
            }
        }

        if let Ty::Union(choices) = target
            && choices.len() >= 16
            && items.len() >= 16
        {
            // Both slices hold their allocations alive throughout this check.
            let known: HashSet<_> = choices.iter().filter_map(exact).collect();
            return items
                .iter()
                .all(|item| exact(item).is_some_and(|key| known.contains(&key)) || fits(item));
        }
        items.iter().all(fits)
    }

    /// For values we won't convert, such as the ones a type test
    /// recognizes or a callable returns. Keep proofs and assumptions
    /// made while allowing conversion out of this comparison, including
    /// when a recursive record holds a type describing itself.
    fn without_conversion(&mut self, mine: &Ty, theirs: &Ty) -> bool {
        if self.convert {
            mine.fits_in(theirs, self.strict, false)
        } else {
            self.fits(mine, theirs)
        }
    }

    /// If a record has the same pair of subtrees under several keys,
    /// checking every path can take exponential time.
    fn field_fits(&mut self, mine: &Ty, theirs: &Ty) -> bool {
        let Some((a, b)) = SharedType::for_comparison(mine).zip(SharedType::for_comparison(theirs))
        else {
            return self.fits(mine, theirs);
        };
        self.repeated(mine, theirs, (FitPart::Shared(a), FitPart::Shared(b)))
    }

    /// A union can reach the same alias along many paths. On the left
    /// we have to prove every alternative fits, on the right we can have
    /// to reject them all. Keep the direction and remember both answers.
    fn member_fits(&mut self, a: &Ty, b: &Ty, left: bool) -> bool {
        self.alternatives += 1;
        if self.alternatives <= 16 {
            return self.fits(a, b);
        }
        let (member, other) = if left { (a, b) } else { (b, a) };
        let Some(key) = SharedType::alias(member) else {
            return self.fits(a, b);
        };
        let Some(fixed) = FitPart::other(other) else {
            return self.fits(a, b);
        };
        let choice = FitPart::Shared(key);
        let pair = if left {
            (choice, fixed)
        } else {
            (fixed, choice)
        };
        self.repeated(a, b, pair)
    }

    /// Only an answer reached outside all recursive assumptions can
    /// be reused in another part of the comparison.
    fn repeated(&mut self, mine: &Ty, theirs: &Ty, pair: (FitPart, FitPart)) -> bool {
        if !self.assumed.is_empty() {
            return self.fits(mine, theirs);
        }
        if let Some((_, _, fits)) = self.complete.as_ref().and_then(|done| done.get(&pair)) {
            return *fits;
        }
        let fits = self.fits(mine, theirs);
        self.complete
            .get_or_insert_default()
            .insert(pair, (mine.clone(), theirs.clone(), fits));
        fits
    }

    /// Whether an object of type `mine` holds each definition of another
    /// kind that `theirs` says its objects hold, of a type that fits. No
    /// written type names one, so this only tells apart the types the
    /// checker works out.
    fn definitions_fit(&mut self, mine: &ObjectTy, theirs: &ObjectTy) -> bool {
        theirs.definitions.iter().all(|(key, theirs)| {
            mine.definition(key)
                .is_some_and(|mine| self.fits(&mine.clone(), theirs))
        })
    }

    /// Whether the fields of an object of type `mine` that `theirs`'s
    /// types for other fields take fit them: those `mine` lists and does
    /// not, and those of its own types for other fields.
    fn rests_fit(&mut self, mine: &ObjectTy, theirs: &ObjectTy) -> bool {
        if theirs.rests.is_empty() {
            return true;
        }
        // A type parameter's fields are not known.
        if !mine.spreads.is_empty() {
            return false;
        }
        for (key, value) in &theirs.rests {
            // If all values fit, the key can't affect the result. In
            // particular, Object's [Any]: Any needs no field lookups.
            if matches!(value, Ty::Any) && mine.values_fit_any() {
                continue;
            }
            for (name, ty) in &mine.fields {
                let literal = Ty::Literal(Literal::String(name.clone()));
                if theirs.field(name).is_none() && literal.fits(key) && !self.fits(ty, value) {
                    return false;
                }
            }
            for (listed, ty) in &mine.keyed {
                if theirs.keyed_field(listed).is_none() && listed.fits(key) && !self.fits(ty, value)
                {
                    return false;
                }
            }
            for (other, ty) in &mine.rests {
                if other.intersect(key) != Ty::Never && !self.fits(ty, value) {
                    return false;
                }
            }
        }
        true
    }

    fn fits(&mut self, a: &Ty, b: &Ty) -> bool {
        match (a, b) {
            (Ty::Error, _) | (_, Ty::Error) | (Ty::Never, _) => return true,
            // Its parameters' types are known only at each call, so it can
            // be held only as itself: see `Ty::Lambda`.
            (Ty::Lambda(_), Ty::Any) => return false,
            (_, Ty::Any) => return true,
            _ => {}
        }
        // Structural equality would walk every path through two shared
        // data records before we even begin checking their fields. The
        // ordinary field check handles those records directly.
        if let (Ty::Object(mine), Ty::Object(theirs)) = (a, b) {
            if Arc::ptr_eq(mine, theirs) {
                return true;
            }
            if mine.definitions().is_empty() && mine.is_data_record() {
                return self.unfold(a, b);
            }
        }
        if a == b {
            return true;
        }
        // A type that refers to itself is compared by unfolding it, which
        // could go on without end: a comparison already under way is taken
        // to hold. Once it has been worked out it is not: it may have
        // failed, and must not hold for the comparisons after it.
        let recursive = |ty: &Ty| matches!(ty, Ty::Named(named) if named.def.is_recursive());
        if !recursive(a) && !recursive(b) {
            return self.unfold(a, b);
        }
        let pair = (a.clone(), b.clone());
        if self.assumed.contains(&pair) {
            return true;
        }
        self.assumed.push(pair);
        let fits = self.unfold(a, b);
        self.assumed.pop();
        fits
    }

    /// Whether `a` fits `b`, taking an alias on either side as what it
    /// names.
    fn unfold(&mut self, a: &Ty, b: &Ty) -> bool {
        // A type parameter fits its bound as written, before the bound is
        // taken as what it stands for: `T: ToString` fits `ToString`, and
        // `This` in an `impl` for a distinct type fits that type.
        if let (Ty::Var(var), Ty::Named(_)) = (a, b) {
            let bound = var.bound();
            if self.fits(&bound, b) {
                return true;
            }
        }
        // Two uses of one trait with type parameters, whose arguments fit
        // as its members use them: `Iterable<Int>` fits `Iterable<Int |
        // String>`. This holds before either is unfolded, which a type
        // parameter in the arguments, as inside a generic function, needs.
        // Arguments that do not fit say nothing: the meanings are compared.
        if let (Ty::Named(mine), Ty::Named(theirs)) = (a, b)
            && mine.def.id == theirs.def.id
            && mine.def.is_trait()
            && !mine.args.is_empty()
        {
            let variance = mine.def.variance();
            let fits = mine.args.iter().zip(&theirs.args).zip(&variance).all(
                |((mine, theirs), variance)| {
                    let both = !variance.given && !variance.taken;
                    (!(variance.given || both) || self.fits(mine, theirs))
                        && (!(variance.taken || both) || self.fits(theirs, mine))
                },
            );
            if fits {
                return true;
            }
        }
        match (a, b) {
            (Ty::Named(named), _) if named.def.is_alias() => {
                let payload = named.payload().clone();
                self.fits(&payload, b)
            }
            (_, Ty::Named(named)) if named.def.is_alias() => {
                let payload = named.payload().clone();
                self.fits(a, &payload)
            }
            (Ty::Union(members), _) => {
                Self::all_fit(members, b, |member| self.member_fits(member, b, true))
            }
            (_, Ty::Union(members)) => members
                .iter()
                .any(|member| self.member_fits(a, member, false)),
            // Members of an implicit enum are their names and their
            // fields: one fits another of the same name whose fields its
            // own fit.
            (Ty::Named(mine), Ty::Named(theirs))
                if (mine.def.is_implicit() || theirs.def.is_implicit())
                    && same_member(&mine.def, &theirs.def) =>
            {
                let (mine, theirs) = (mine.payload().clone(), theirs.payload().clone());
                self.fits(&mine, &theirs)
            }
            // A named type fits itself, given types that fit, since values
            // never change. A member fits its enum.
            (Ty::Named(mine), Ty::Named(theirs))
                if mine.def.id == theirs.def.id
                    || mine
                        .def
                        .family()
                        .is_some_and(|family| family.id == theirs.def.id) =>
            {
                mine.def.id != theirs.def.id
                    || mine
                        .args
                        .iter()
                        .zip(&theirs.args)
                        .all(|(mine, theirs)| self.fits(mine, theirs))
            }
            // Its values are values of its payload, or of its bound.
            (Ty::Named(named), _) => {
                let payload = named.payload().clone();
                self.fits(&payload, b)
            }
            // Only its own values fit a distinct type, an enum or a member.
            (_, Ty::Named(_)) => false,
            (Ty::Var(mine), Ty::Var(theirs)) if mine.id == theirs.id => true,
            // `{ ...T }` is `T`.
            (Ty::Object(object), _) if lone_spread(object).is_some() => {
                let spread = lone_spread(object).expect("checked above").clone();
                self.fits(&spread, b)
            }
            (_, Ty::Object(object)) if lone_spread(object).is_some() => {
                let spread = lone_spread(object).expect("checked above").clone();
                self.fits(a, &spread)
            }
            (Ty::Var(var), _) => {
                let bound = var.bound();
                self.fits(&bound, b)
            }
            (_, Ty::Var(_)) => false,
            (Ty::Exact(mine), Ty::Exact(theirs)) => {
                self.without_conversion(mine, theirs) && self.without_conversion(theirs, mine)
            }
            (Ty::Exact(mine) | Ty::Type(mine), Ty::Type(theirs)) => {
                self.without_conversion(mine, theirs)
            }
            (Ty::Literal(literal), _) if literal.base() == *b => true,
            (Ty::Int | Ty::Literal(Literal::Int(_)), Ty::Float) => self.convert,
            (Ty::List(mine), Ty::List(theirs)) => {
                let (mine, theirs) = ((**mine).clone(), (**theirs).clone());
                self.fits(&mine, &theirs)
            }
            (Ty::Tuple(mine), Ty::Tuple(theirs)) => {
                mine.len() == theirs.len()
                    && mine
                        .iter()
                        .zip(theirs.iter())
                        .all(|(mine, theirs)| self.fits(mine, theirs))
            }
            (Ty::Tuple(items), Ty::List(element)) => {
                Self::all_fit(items, element, |item| self.fits(item, element))
            }
            // An object type that spreads a type parameter's values holds
            // only those of objects that spread it too, whose other fields
            // it lists.
            (Ty::Object(mine), Ty::Object(theirs)) if !theirs.spreads.is_empty() => {
                theirs
                    .spreads
                    .iter()
                    .all(|spread| mine.spreads.contains(spread))
                    && mine.fields.iter().all(|(name, mine)| {
                        theirs
                            .field(name)
                            .is_some_and(|(_, theirs)| self.fits(&mine.clone(), &theirs.clone()))
                    })
                    && theirs
                        .fields
                        .iter()
                        .all(|(name, _)| mine.field(name).is_some())
                    && self.definitions_fit(mine, theirs)
            }
            (Ty::Object(mine), Ty::Object(theirs)) => {
                if self.strict
                    && !(mine.fields.len() == theirs.fields.len()
                        && mine.spreads.is_empty()
                        && mine.keyed.len() == theirs.keyed.len()
                        && mine.rests == theirs.rests)
                {
                    return false;
                }
                let fields_fit = theirs.fields.iter().all(|(name, theirs)| {
                    mine.lookup(name)
                        .is_some_and(|mine| self.field_fits(&mine, theirs))
                });
                let keyed_fit = theirs.keyed.iter().all(|(key, theirs)| {
                    mine.keyed_field(key)
                        .is_some_and(|mine| self.field_fits(mine, theirs))
                });
                fields_fit
                    && keyed_fit
                    && self.rests_fit(mine, theirs)
                    && self.definitions_fit(mine, theirs)
            }
            (Ty::Function(_) | Ty::Lambda(_), Ty::Callable) => true,
            (Ty::Function(mine), Ty::Function(theirs)) => function_fits(mine, theirs, self),
            _ => false,
        }
    }
}

/// The article for `word`: "an" before a vowel, otherwise "a".
fn article(word: &str) -> &'static str {
    match word.chars().next() {
        Some('A' | 'E' | 'I' | 'O' | 'U' | 'a' | 'e' | 'i' | 'o' | 'u') => "an",
        _ => "a",
    }
}

/// The type of an object made of the fields of a value of `base`, then
/// those of a value of `given`, which replace any of the same name. Both
/// must be objects; a union gives a union of such objects. `Error` if
/// either can be something else.
pub(crate) fn spread_into(base: &Ty, given: &Ty) -> Ty {
    let given = given.operational();
    let mut made = Vec::new();
    for base in base.members().iter() {
        let Ty::Object(base) = base else {
            return Ty::Error;
        };
        for given in given.members().iter() {
            let Ty::Object(given) = given else {
                return Ty::Error;
            };
            let mut fields: Vec<(Arc<str>, Ty)> = base
                .fields
                .iter()
                .filter(|(name, _)| given.field(name).is_none())
                .cloned()
                .collect();
            fields.extend(given.fields.iter().cloned());
            let mut spreads = base.spreads.clone();
            spreads.extend(given.spreads.iter().cloned());
            let mut keyed: Vec<(Ty, Ty)> = base
                .keyed
                .iter()
                .filter(|(key, _)| given.keyed_field(key).is_none())
                .cloned()
                .collect();
            keyed.extend(given.keyed.iter().cloned());
            let mut rests = base.rests.clone();
            rests.extend(given.rests.iter().cloned());
            // It holds no definitions of other kinds: a spread the checker
            // types this way, of a type parameter's value or in a written
            // type, does not copy them while the program runs. A block's
            // spread of a known object types its definitions itself.
            made.push(Ty::Object(Arc::new(
                ObjectTy::keyed(spreads, fields, keyed, rests)
                    .with_origins(spread_origins(base, given)),
            )));
        }
    }
    Ty::union(made)
}

/// `{ [Any]: Any }`: every object, which the prelude names `Object`.
pub(crate) fn every_object() -> Ty {
    Ty::Object(Arc::new(ObjectTy::keyed(
        Vec::new(),
        Vec::new(),
        Vec::new(),
        vec![(Ty::Any, Ty::Any)],
    )))
}

/// What a spread of an object whose other fields `rests` describes may
/// replace a field with, whose key has the literal type `key`: the union
/// of the value types of those whose key type takes it, or `None` if none
/// does. The field is there either way, holding its own value or one of
/// those.
pub(crate) fn replaced_by_rests(rests: &[(Ty, Ty)], key: &Ty) -> Option<Ty> {
    let values: Vec<Ty> = rests
        .iter()
        .filter(|(rest, _)| key.fits(rest))
        .map(|(_, value)| value.clone())
        .collect();
    (!values.is_empty()).then(|| Ty::union(values))
}

/// Where the fields of an object made of those of `base` and then those
/// of `given` were written: where `given`'s were, for those it lists, and
/// otherwise where `base`'s were.
fn spread_origins(base: &ObjectTy, given: &ObjectTy) -> Option<Origins> {
    match (base.origins(), given.origins()) {
        (None, None) => None,
        (Some(base_origins), _) if given.fields.is_empty() => Some(base_origins.clone()),
        (None, Some(given_origins)) => Some(given_origins.clone()),
        (base_origins, given_origins) => {
            let mut origins: Vec<(Arc<str>, Arc<[crate::facts::SymbolKey]>)> = base_origins
                .iter()
                .flat_map(|origins| origins.iter())
                .filter(|(name, _)| given.field(name).is_none())
                .cloned()
                .collect();
            origins.extend(
                given_origins
                    .iter()
                    .flat_map(|origins| origins.iter())
                    .cloned(),
            );
            Some(origins.into())
        }
    }
}

/// Whether some value is of both `a` and `b`, neither of which is a union,
/// as far as `==` is concerned: literal types are widened, and an `Int`
/// can equal a `Float`. A distinct type's values are marked, so they are
/// never equal to a plain literal: `Version{ "1" } == "1"` cannot hold.
fn members_may_equal(a: &Ty, b: &Ty, assumed: &mut Overlap) -> bool {
    let nominal = |ty: &Ty| matches!(ty, Ty::Named(named) if !named.def.is_alias());
    match (a, b) {
        (Ty::Var(var), _) => assumed.check(&var.bound(), b),
        (_, Ty::Var(var)) => assumed.check(a, &var.bound()),
        // Any two types can be equal.
        (Ty::Type(_) | Ty::Exact(_), Ty::Type(_) | Ty::Exact(_)) => true,
        // Two objects can be equal unless a field both have cannot.
        (Ty::Object(mine), Ty::Object(theirs)) => mine.fields.iter().all(|(name, mine)| {
            theirs
                .lookup(name)
                .is_none_or(|theirs| assumed.fields(mine, &theirs))
        }),
        // Every value of a distinct type, an enum or a member is marked, so
        // it shares values only with a type it fits, or that fits it.
        // Two members of an implicit enum of one name can be equal if their
        // fields can.
        (Ty::Named(mine), Ty::Named(theirs))
            if (mine.def.is_implicit() || theirs.def.is_implicit())
                && same_member(&mine.def, &theirs.def) =>
        {
            assumed.check(mine.payload(), theirs.payload())
        }
        _ if nominal(a) || nominal(b) => a.fits(b) || b.fits(a),
        _ => {
            let (a, b) = (a.widen(), b.widen());
            // These are already widened individual members. Aliases,
            // nominal types and type parameters were handled above.
            let numeric = |ty: &Ty| matches!(ty, Ty::Int | Ty::Float);
            (numeric(&a) && numeric(&b)) || a.fits(&b) || b.fits(&a) || lists_may_equal(&a, &b)
        }
    }
}

/// Whether `a` and `b` declare the same member of the same enum, by its
/// name.
pub(crate) fn same_member(a: &TypeDef, b: &TypeDef) -> bool {
    match (a.family(), b.family()) {
        (Some(mine), Some(theirs)) => mine.id == theirs.id && a.member_name() == b.member_name(),
        _ => false,
    }
}

/// Whether two payloads of members of an implicit enum can be joined: two
/// objects with fields of the same names, or two values that are not
/// objects.
pub(crate) fn same_fields(a: &Ty, b: &Ty) -> bool {
    match (a, b) {
        (Ty::Object(a), Ty::Object(b)) => {
            a.fields.len() == b.fields.len()
                && a.fields.iter().all(|(name, _)| b.field(name).is_some())
        }
        (Ty::Object(_), _) | (_, Ty::Object(_)) => false,
        _ => true,
    }
}

/// The type parameter an object type holds every field of, if that is all
/// it is: `{ ...T }`, which is `T`.
fn lone_spread(object: &ObjectTy) -> Option<&Ty> {
    match (&object.spreads[..], &object.fields[..]) {
        ([spread], []) if object.keyed.is_empty() && object.rests.is_empty() => Some(spread),
        _ => None,
    }
}

/// Whether two list types share a value: any two do, since both hold the
/// empty list.
fn lists_may_equal(a: &Ty, b: &Ty) -> bool {
    matches!((a, b), (Ty::List(_), Ty::List(_)))
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn int(value: i64) -> Ty {
        Ty::Literal(Literal::Int(Int::from(value)))
    }

    pub(super) fn string(text: &str) -> Ty {
        Ty::Literal(Literal::String(text.into()))
    }

    fn boolean(value: bool) -> Ty {
        Ty::Literal(Literal::Bool(value))
    }

    /// A declaration is where it is written: made twice, as two
    /// computations that each check it would make it, it is one type, its
    /// values carry one mark, and so do its implicit members'.
    #[test]
    fn a_declaration_made_twice_is_one_type() {
        let at = |file: u32, start: u32| {
            gcsl2_diagnostics::Span::new(
                gcsl2_diagnostics::FileId::from_index(file),
                gcsl2_diagnostics::TextRange::empty(start.into()),
            )
        };
        let make = |span, kind| {
            Arc::new(TypeDef::new(
                DeclId::At(span, Role::Type),
                "Version".into(),
                Vec::new(),
                kind,
            ))
        };
        let named = |def: &Arc<TypeDef>| NamedTy::new(def.clone(), Vec::new());
        let (first, second) = (
            make(at(1, 5), DefKind::Distinct),
            make(at(1, 5), DefKind::Distinct),
        );
        assert_eq!(named(&first), named(&second));
        assert_eq!(named(&first).mark(), named(&second).mark());
        let elsewhere = make(at(2, 5), DefKind::Distinct);
        assert_ne!(named(&first), named(&elsewhere));
        assert_ne!(named(&first).mark(), named(&elsewhere).mark());
        let (one, other) = (
            make(at(1, 9), DefKind::Enum { implicit: true }),
            make(at(1, 9), DefKind::Enum { implicit: true }),
        );
        let (one, other) = (
            Arc::new(TypeDef::implicit_member(one, "A")),
            Arc::new(TypeDef::implicit_member(other, "A")),
        );
        assert_eq!(one.id(), other.id());
        assert_eq!(named(&one).mark(), named(&other).mark());
    }

    /// A member of an implicit enum is its name and its fields, wherever
    /// each value of it is made.
    #[test]
    fn implicit_members_are_their_names_and_fields() {
        let at = |n: u32| {
            Some(gcsl2_diagnostics::Span::new(
                gcsl2_diagnostics::FileId::from_index(0),
                gcsl2_diagnostics::TextRange::empty(n.into()),
            ))
        };
        let family = Arc::new(TypeDef::new(
            DeclId::At(at(0).expect("a place"), Role::Type),
            "Problem".into(),
            Vec::new(),
            DefKind::Enum { implicit: true },
        ));
        let member = Arc::new(TypeDef::implicit_member(family, "A"));
        let made = |payload: Ty, origin| {
            Ty::Named(Arc::new(NamedTy::implicit(member.clone(), payload, origin)))
        };
        assert_eq!(made(Ty::Int, at(1)), made(Ty::Int, at(2)));
        assert_ne!(made(Ty::Int, at(1)), made(Ty::String, at(1)));
        assert_eq!(
            Ty::union([made(Ty::Int, at(1)), made(Ty::Int, at(2))]),
            made(Ty::Int, at(1))
        );
    }

    #[test]
    fn unions_are_simplified() {
        assert_eq!(Ty::union([int(1), Ty::Int]), Ty::Int);
        assert_eq!(Ty::union([Ty::Int, int(1), Ty::Int]), Ty::Int);
        assert_eq!(Ty::union([boolean(true), boolean(false)]), Ty::Bool);
        assert_eq!(Ty::union([Ty::Never, Ty::String]), Ty::String);
        assert_eq!(Ty::union([]), Ty::Never);
        assert_eq!(
            Ty::union([int(1), Ty::union([int(2), int(1)])]).to_string(),
            "1 | 2"
        );
        assert_eq!(
            Ty::union([Ty::List(Arc::new(int(1))), Ty::List(Arc::new(Ty::Int))]).to_string(),
            "List<Int>"
        );
    }

    #[test]
    fn narrowing() {
        let ty = Ty::union([Ty::Int, Ty::String, Ty::None]);
        assert_eq!(ty.intersect(&Ty::Int), Ty::Int);
        assert_eq!(ty.intersect(&int(1)), int(1));
        assert_eq!(ty.subtract(&Ty::None).to_string(), "Int | String");
        assert_eq!(ty.subtract(&int(1)), ty);
        assert_eq!(Ty::Bool.subtract(&boolean(true)), boolean(false));
        let modes = Ty::union([string("debug"), string("release")]);
        assert_eq!(modes.subtract(&string("debug")), string("release"));
        assert_eq!(modes.subtract(&Ty::String), Ty::Never);
        assert_eq!(Ty::Int.intersect(&Ty::Float), Ty::Never);
    }

    #[test]
    fn narrowing_shared_scalar_aliases_keeps_the_first_member_order() {
        let mut ty = Ty::written_union([string("source"), Ty::Int, Ty::Bool, Ty::None]);
        for i in 0..32 {
            let span = Span::new(gcsl2_diagnostics::FileId::from_index(i), Default::default());
            let id = DeclId::At(span, Role::Type);
            let def = Arc::new(TypeDef::new(id, "Choice".into(), vec![], DefKind::Alias));
            def.set_target(ty);
            let alias = || Ty::Named(Arc::new(NamedTy::new(def.clone(), vec![])));
            ty = Ty::written_union([alias(), alias()]);
        }
        assert_eq!(
            ty.intersect(&ty).to_string(),
            r#""source" | Int | Bool | None"#
        );
        assert_eq!(
            ty.subtract(&boolean(true)).to_string(),
            r#""source" | Int | false | None"#
        );
        assert_eq!(ty.narrow_equal(&int(4)), int(4));
        assert_eq!(Ty::None.subtract(&ty), Ty::Never);
    }

    #[test]
    fn literals_are_shown_as_written() {
        assert_eq!(
            Ty::union([string("a\"b"), int(-3), boolean(true), Ty::None]).to_string(),
            "\"a\\\"b\" | -3 | true | None"
        );
    }

    pub(super) fn object(fields: &[(&str, Ty)]) -> Ty {
        Ty::Object(Arc::new(ObjectTy::new(
            fields
                .iter()
                .map(|(name, ty)| (Arc::from(*name), ty.clone()))
                .collect(),
        )))
    }

    #[test]
    fn wide_field_and_origin_indexes_match_first_occurrences_after_replacement() {
        use crate::facts::SymbolKey;
        for count in [0, 1, 31, 32, 33, 256] {
            let fields: Vec<_> = (0..count)
                .map(|i| (Arc::<str>::from(format!("f{}", i % 29)), int(i)))
                .collect();
            let origins: Origins = fields
                .iter()
                .enumerate()
                .rev()
                .map(|(i, (name, _))| {
                    let key = SymbolKey::BuiltIn(format!("at-{i}").into());
                    (name.clone(), Arc::from([key]))
                })
                .collect();
            let check = |object: &ObjectTy| {
                for i in 0..31 {
                    let name = format!("f{i}");
                    let first = object
                        .fields()
                        .iter()
                        .enumerate()
                        .find_map(|(index, (n, ty))| (**n == name).then_some((index, ty)));
                    assert_eq!(object.field(&name), first);
                    assert_eq!(
                        object.field_origins(&name),
                        object.origins().and_then(|all| all
                            .iter()
                            .find_map(|(field, places)| (**field == name).then_some(places)))
                    );
                }
            };
            let original = ObjectTy::new(fields.clone()).with_origins(Some(origins.clone()));
            check(&original);
            let mut changed = original.with_fields(fields.into_iter().rev().collect());
            check(&changed);
            changed.set_origins(Some(origins.iter().rev().cloned().collect()));
            check(&changed);
            changed.set_origins(None);
            check(&changed);
            check(&original);
        }
    }

    #[test]
    fn data_records_keep_only_unambiguous_fields_without_methods() {
        let leaf = object(&[("score", Ty::Float), ("name", Ty::String)]);
        let data = ObjectTy::new(vec![
            ("source".into(), leaf.clone()),
            ("builds".into(), Ty::List(Arc::new(leaf.clone()))),
            (
                "flags".into(),
                Ty::Tuple(Arc::from([leaf, int(1), Ty::None])),
            ),
        ]);
        assert!(data.is_data_record());
        // A replacement must not inherit the cached answer. In particular
        // looking up the second field would find an integer for a float.
        let changed =
            data.with_fields(vec![("score".into(), Ty::Int), ("score".into(), Ty::Float)]);
        assert!(!changed.is_data_record());
        let method = object(&[("read", function(&[], Ty::Int, false))]);
        let nested = Ty::Tuple(Arc::from([method]));
        assert!(
            !data
                .with_fields(vec![("items".into(), nested)])
                .is_data_record()
        );
        let rest = ObjectTy::keyed(vec![], vec![], vec![], vec![(Ty::String, Ty::Int)]);
        assert!(!rest.is_data_record());
        assert!(data.is_data_record());
    }

    #[test]
    fn objects_fit_field_by_field() {
        let git = object(&[("kind", string("git"))]);
        let tar = object(&[("kind", string("tar"))]);
        let any = object(&[("kind", Ty::String)]);
        assert!(git.fits(&any));
        assert!(!any.fits(&git));
        assert!(!git.fits(&tar));
        assert!(!git.fits(&object(&[("other", Ty::String)])));
        assert_eq!(git.widen(), any);
        assert_eq!(Ty::union([git.clone(), any.clone()]), any);
        let either = Ty::union([git, tar]);
        assert_eq!(either.to_string(), r#"{ kind: "git" } | { kind: "tar" }"#);
        assert_eq!(
            Ty::Object(either.as_object().expect("one shape")).to_string(),
            r#"{ kind: "git" | "tar" }"#
        );
        let mixed = Ty::union([any.clone(), object(&[("name", Ty::String)])]);
        assert!(mixed.as_object().is_none());
        assert!(
            Ty::union([Ty::Int, Ty::empty_object()])
                .as_object()
                .is_none()
        );
    }

    #[test]
    fn what_may_be_equal() {
        assert!(int(3).may_equal(&int(4)));
        assert!(Ty::Int.may_equal(&Ty::Float));
        assert!(!Ty::Int.may_equal(&Ty::Bool));
        assert!(Ty::union([Ty::Int, Ty::None]).may_equal(&Ty::None));
        assert!(Ty::List(Arc::new(Ty::Int)).may_equal(&Ty::List(Arc::new(Ty::String))));
    }

    #[test]
    fn exact_record_equality_checks_all_fields_of_independently_shared_graphs() {
        fn graph(mut ty: Ty) -> Ty {
            for _ in 0..24 {
                ty = object(&[("a", Ty::List(Arc::new(ty.clone()))), ("b", ty)]);
            }
            ty
        }
        let a = graph(Ty::Int);
        let b = graph(Ty::Int);
        assert!(a == b);
        let pair = |left, right| object(&[("first", left), ("last", right)]);
        assert!(pair(a.clone(), a.clone()) != pair(b.clone(), graph(Ty::Float)));
        assert!(pair(a.clone(), a) != object(&[("last", b.clone()), ("first", b)]));
    }

    #[test]
    fn equality_can_reuse_an_inferred_record_pair() {
        fn tree(mut ty: Ty) -> Ty {
            for _ in 0..24 {
                ty = object(&[("first", ty.clone()), ("second", ty)]);
            }
            ty
        }
        let mut equality = Overlap::new(members_may_equal);
        let left = tree(Ty::Int);
        assert!(equality.check(&left, &tree(Ty::Float)));
        assert_eq!(equality.complete.as_ref().unwrap().len(), 23);
        assert!(!equality.check(&left, &tree(Ty::String)));
    }

    #[test]
    fn equality_reuses_shared_alias_pairs_but_not_recursive_assumptions() {
        let declaration = |file| {
            let span = Span::new(
                gcsl2_diagnostics::FileId::from_index(file),
                Default::default(),
            );
            let id = DeclId::At(span, Role::Type);
            Arc::new(TypeDef::new(id, "Node".into(), vec![], DefKind::Alias))
        };
        let alias = |def: &Arc<TypeDef>| Ty::Named(Arc::new(NamedTy::new(def.clone(), vec![])));
        let tree = |start, mut ty: Ty| {
            for i in start..start + 12 {
                let def = declaration(i);
                def.set_target(ty);
                ty = object(&[("left", alias(&def)), ("right", alias(&def))]);
            }
            ty
        };
        let left = tree(0, Ty::Int);
        let mut equality = Overlap::new(members_may_equal);
        assert!(equality.check(&left, &tree(12, Ty::Float)));
        assert_eq!(equality.complete.unwrap().len(), 12);
        assert!(!left.may_equal(&tree(12, Ty::String)));

        let recursive = declaration(24);
        recursive.set_target(object(&[("next", alias(&recursive))]));
        recursive.set_recursive();
        let wrapper = declaration(25);
        wrapper.set_target(object(&[("tree", alias(&recursive))]));
        let ty = object(&[("root", alias(&wrapper))]);
        let mut equality = Overlap::new(members_may_equal);
        assert!(equality.check(&ty, &ty));
        assert_eq!(equality.cutoffs, 1);
        assert!(equality.complete.is_none());
        recursive.clear();
    }

    #[test]
    fn searching_shared_types_visits_subtrees_once_and_still_checks_the_last_field() {
        let tree = || {
            let mut row = Ty::Int;
            for _ in 0..32 {
                row = object(&[("left", row.clone()), ("right", row)]);
            }
            row
        };
        let row = tree();
        assert!(!row.holds_uses());
        assert!(!row.mentions_lambda());
        assert!(!has_lambda(&row));
        assert!(!row.holds_var());
        assert!(row.fits(&tree()));
        let span = Span::new(gcsl2_diagnostics::FileId::from_index(0), Default::default());
        let id = DeclId::At(span, Role::Type);
        let def = Arc::new(TypeDef::new(id, "Last".into(), vec![], DefKind::Alias));
        def.set_target(Ty::String);
        let last = Ty::Named(Arc::new(NamedTy::new(def, vec![])));
        assert!(object(&[("row", row), ("last", last)]).holds_uses());
    }

    #[test]
    fn union_fits_reuse_successes_and_failures_in_their_own_direction() {
        let repeated = |mut ty| {
            for i in 0..24 {
                let span = Span::new(gcsl2_diagnostics::FileId::from_index(i), Default::default());
                let def = Arc::new(TypeDef::new(
                    DeclId::At(span, Role::Type),
                    "Options".into(),
                    vec![],
                    DefKind::Alias,
                ));
                def.set_target(ty);
                let alias = || Ty::Named(Arc::new(NamedTy::new(def.clone(), vec![])));
                ty = Ty::Union(vec![alias(), alias()].into());
            }
            ty
        };
        let records = repeated(object(&[("n", Ty::Int)]));
        assert!(!Ty::Int.fits(&records));
        let wide = object(&[("n", Ty::Int), ("extra", Ty::Bool)]);
        assert!(wide.fits(&records));
        assert!(!wide.fits_strictly(&records));
        let ints = repeated(Ty::Int);
        assert!(ints.fits_converting(&Ty::Float));
        assert!(!ints.fits(&Ty::Float));
        assert!(ints.fits(&Ty::Error));
        assert!(Ty::Float.fits(&Ty::Union(vec![ints.clone(), Ty::Error].into())));
        assert!(!Ty::Union(vec![ints.clone(), Ty::String].into()).fits(&Ty::Int));
        let one = repeated(int(1));
        let args = Ty::Union(vec![int(1), int(2)].into());
        assert!(!args.fits(&one));
        assert!(args.fits(&Ty::Union(vec![one, int(2)].into())));
        let narrow = function(std::slice::from_ref(&ints), ints.clone(), false);
        let wide = function(&[Ty::Float], Ty::Float, false);
        assert!(!narrow.fits_converting(&wide));
        assert!(!wide.fits_converting(&narrow));
        let integer_input = function(std::slice::from_ref(&ints), Ty::Float, false);
        assert!(wide.fits_converting(&integer_input));
        assert!(!function(&[Ty::Float], ints, false).fits_converting(&integer_input));
    }

    #[test]
    fn fitting_shared_object_fields_keeps_directions_and_modes_separate() {
        let tree = |mut ty: Ty, aliases: bool| {
            for i in 0..14 {
                if aliases {
                    let span =
                        Span::new(gcsl2_diagnostics::FileId::from_index(i), Default::default());
                    let id = DeclId::At(span, Role::Type);
                    let def = Arc::new(TypeDef::new(id, "Node".into(), vec![], DefKind::Alias));
                    def.set_target(ty);
                    ty = Ty::Named(Arc::new(NamedTy::new(def, vec![])));
                }
                ty = object(&[("left", ty.clone()), ("right", ty)]);
            }
            ty
        };
        let values = tree(Ty::Int, false);
        let required = tree(Ty::Float, true);
        let mut fitting = Fitting {
            strict: false,
            convert: true,
            assumed: Vec::new(),
            alternatives: 0,
            complete: None,
        };
        assert!(fitting.fits(&values, &required));
        assert_eq!(fitting.complete.as_ref().unwrap().len(), 13);
        assert!(!fitting.fits(&required, &values));
        assert!(!values.fits(&required));
        let wide = tree(object(&[("x", Ty::Int), ("y", Ty::Int)]), true);
        let narrow = tree(object(&[("x", Ty::Int)]), false);
        assert!(wide.fits(&narrow));
        assert!(!wide.fits_strictly(&narrow));
    }

    #[test]
    fn objects_are_open_but_unions_keep_them_apart() {
        let git = object(&[("kind", string("git")), ("url", Ty::String)]);
        let tar = object(&[("kind", string("tar")), ("path", Ty::String)]);
        let kind = object(&[("kind", Ty::String)]);
        // An object with more fields fits, in any order.
        assert!(git.fits(&kind));
        assert!(object(&[("url", Ty::String), ("kind", string("git"))]).fits(&git));
        assert!(!kind.fits(&git));
        // A union does not absorb an object into one with fewer fields.
        let either = Ty::union([git.clone(), tar.clone()]);
        assert_eq!(either.members().len(), 2);
        assert_eq!(Ty::union([git.clone(), kind.clone()]).members().len(), 2);
        // Reading a field every member has.
        assert_eq!(
            either.field("kind").map(|ty| ty.to_string()),
            Some(r#""git" | "tar""#.to_owned())
        );
        assert_eq!(either.field("url"), None);
        // Narrowing by an object pattern.
        let only_git = object(&[("kind", string("git"))]);
        assert_eq!(either.intersect(&only_git), git);
        assert_eq!(either.subtract(&only_git), tar);
        let kinds = object(&[("kind", Ty::union([string("git"), string("tar")]))]);
        assert_eq!(
            kinds.subtract(&only_git),
            object(&[("kind", string("tar"))])
        );
    }

    #[test]
    fn large_inferred_lists_match_exact_and_structural_alternatives() {
        let items: Vec<_> = (0..128).map(|i| object(&[("id", int(i))])).collect();
        let target = Ty::written_union(items.iter().rev().cloned().chain([Ty::Float]));
        let list = Ty::List(Arc::new(target.clone()));
        let mut visits = 0;
        assert!(Fitting::all_fit(&items, &target, |_| {
            visits += 1;
            false
        }));
        assert_eq!(visits, 0);
        let with = |last| items.iter().cloned().chain([last]);
        let tuple = |last| Ty::Tuple(with(last).collect());
        let choices = |last| Ty::written_union(with(last));
        assert!(tuple(object(&[("id", int(0))])).fits(&list));
        let wider = object(&[("id", int(3)), ("extra", Ty::None)]);
        assert!(choices(wider.clone()).fits(&target));
        assert!(!choices(wider).fits_strictly(&target));
        assert!(tuple(int(1)).fits_converting(&list));
        assert!(!tuple(int(1)).fits(&list));
        assert!(!choices(object(&[("id", int(128))])).fits(&target));
        assert!(tuple(alias(object(&[("id", int(3))]), 1)).fits(&list));
        assert!(!tuple(alias(object(&[("id", int(128))]), 2)).fits(&list));
    }

    #[test]
    fn tuples() {
        let pair = Ty::Tuple(vec![string("debug"), string("release")].into());
        let modes = Ty::List(Arc::new(Ty::union([string("debug"), string("release")])));
        assert!(pair.fits(&modes));
        assert!(pair.fits(&Ty::List(Arc::new(Ty::String))));
        assert!(!modes.fits(&pair));
        assert!(!pair.fits(&Ty::Tuple(vec![Ty::String].into())));
        assert_eq!(pair.to_string(), r#"["debug", "release"]"#);
        assert_eq!(pair.widen().to_string(), "List<String>");
    }

    fn function(params: &[Ty], result: Ty, ordered: bool) -> Ty {
        Ty::Function(Arc::new(FnTy {
            type_params: Vec::new(),
            params: params.iter().cloned().map(ParamTy::positional).collect(),
            result,
            ordered,
            throws: None,
            thunk: false,
        }))
    }

    fn alias(ty: Ty, i: u32) -> Ty {
        let span = Span::new(gcsl2_diagnostics::FileId::from_index(i), Default::default());
        let id = DeclId::At(span, Role::Type);
        let def = Arc::new(TypeDef::new(id, "Choice".into(), vec![], DefKind::Alias));
        def.set_target(ty);
        Ty::Named(Arc::new(NamedTy::new(def, Vec::new())))
    }

    fn unchecked_lambda() -> Ty {
        Ty::Lambda(Arc::new(LambdaTy {
            id: (Default::default(), gcsl2_runtime::ir::BodyId::ROOT),
            shown: "() => …".into(),
            shape: Arc::new(CallShape {
                params: Vec::new(),
                ordered: false,
            }),
        }))
    }

    #[test]
    fn any_rest_accepts_values_except_untyped_lambdas_under_covered_keys() {
        let row = |fields, keyed, rests| {
            Ty::Object(Arc::new(ObjectTy::keyed(vec![], fields, keyed, rests)))
        };
        let rest = |key, ty| row(vec![], vec![], vec![(key, ty)]);
        let strings = rest(Ty::String, Ty::Any);
        let numbers = rest(Ty::Int, Ty::Any);
        for value in [Ty::String, unchecked_lambda()] {
            let accepts = !matches!(value, Ty::Lambda(_));
            let named = object(&[("cb", value.clone())]);
            let keyed = row(vec![], vec![(int(1), value.clone())], vec![]);
            let open = rest(Ty::String, value);
            for object in [&named, &keyed, &open] {
                assert_eq!(object.fits(&every_object()), accepts);
                assert!(!object.fits(&rest(Ty::Any, Ty::Int)));
            }
            assert_eq!(named.fits(&strings), accepts);
            assert!(named.fits(&numbers));
            assert_eq!(keyed.fits(&numbers), accepts);
            assert!(keyed.fits(&strings));
            assert_eq!(open.fits(&strings), accepts);
            assert!(open.fits(&numbers));
        }
        let listed = row(
            vec![("cb".into(), Ty::Callable)],
            vec![(int(1), Ty::Callable)],
            vec![(Ty::Any, Ty::Any)],
        );
        let lambdas = row(
            vec![("cb".into(), unchecked_lambda())],
            vec![(int(1), unchecked_lambda())],
            vec![],
        );
        assert!(lambdas.fits(&listed));
    }

    #[test]
    fn lambda_diagnostics_follow_shared_aliases_and_still_check_late_arguments() {
        let span = Span::new(gcsl2_diagnostics::FileId::from_index(0), Default::default());
        let t = Arc::new(TypeVar::new(DeclId::At(span, Role::Param), "T".into()));
        let def = Arc::new(TypeDef::new(
            DeclId::At(span, Role::Type),
            "Id".into(),
            vec![t.clone()],
            DefKind::Alias,
        ));
        def.set_target(Ty::Var(t));
        def.check_recursion();
        let wrap = |ty| Ty::Named(Arc::new(NamedTy::new(def.clone(), vec![ty])));
        let shared = (1..32).fold(wrap(Ty::Int), |ty, i| {
            alias(Ty::written_union([ty.clone(), ty]), i)
        });
        let mut search = LambdaSearch::default();
        assert!(!search.visit(&shared));
        assert!(search.visits < 500);
        let last = wrap(object(&[("callback", unchecked_lambda())]));
        assert!(has_lambda(&Ty::written_union([shared, last])));
    }

    #[test]
    fn counting_alternatives_skips_empty_aliases_but_keeps_repeats() {
        let empty = (0..32).fold(Ty::Never, |ty, i| {
            alias(Ty::written_union([ty.clone(), ty]), i)
        });
        assert!(!empty.has_multiple_members());
        let single = alias(Ty::written_union([empty.clone(), Ty::String]), 32);
        assert!(!Ty::written_union([single.clone(), empty]).has_multiple_members());
        assert!(Ty::written_union([single.clone(), single]).has_multiple_members());
    }

    #[test]
    fn a_stack_of_union_members_keeps_the_last_alias_expansion_in_place() {
        let first = alias(Ty::written_union([Ty::Int, Ty::Bool]), 0);
        let last = alias(Ty::written_union([Ty::Never, first.clone()]), 1);
        let ty = Ty::written_union([first, Ty::String, last]);
        assert_eq!(ty.test_members().as_ref(), &[Ty::Int, Ty::Bool, Ty::String]);
        assert_eq!(ty.last_members().as_ref(), &[Ty::String, Ty::Int, Ty::Bool]);
        assert_eq!(
            ty.members().as_ref(),
            &[Ty::Int, Ty::Bool, Ty::String, Ty::Int, Ty::Bool]
        );
    }

    #[test]
    fn field_origins_follow_a_shorter_route_to_a_shared_union() {
        let key = crate::facts::SymbolKey::BuiltIn("value".into());
        let row = ObjectTy::new(vec![("n".into(), Ty::Int)])
            .with_origins(Some(Arc::from([("n".into(), Arc::from([key.clone()]))])));
        let shared = alias(Ty::written_union([Ty::Object(Arc::new(row)), Ty::None]), 0);
        let deep = (1..32).fold(shared.clone(), alias);
        // The longer path reaches the alias but cannot follow its payload.
        let both = Ty::written_union([deep, shared]);
        assert_eq!(both.field_origins("n"), vec![key]);
    }

    #[test]
    fn operational_unions_keep_the_order_of_repeated_aliases() {
        let (mut left, mut right) = (int(1), string("source"));
        for i in 0..20 {
            let a = alias(left, i * 2);
            let b = alias(right, i * 2 + 1);
            left = Ty::written_union([a.clone(), b.clone()]);
            right = Ty::written_union([b, a]);
        }
        assert_eq!(
            left.operational(),
            Ty::written_union([int(1), string("source")])
        );
        assert_eq!(
            right.operational(),
            Ty::written_union([string("source"), int(1)])
        );
    }

    #[test]
    fn record_substitution_keeps_duplicates_origins_and_hidden_definitions() {
        let span = Span::new(gcsl2_diagnostics::FileId::from_index(0), Default::default());
        let id = DeclId::At(span, Role::Param);
        let param = Ty::Var(Arc::new(TypeVar::new(id.clone(), "T".into())));
        let place = crate::facts::SymbolKey::BuiltIn("name".into());
        let origins: Origins = Arc::from([("name".into(), Arc::from([place]))]);
        let row = |ty: Ty| {
            Ty::Object(Arc::new(
                ObjectTy::keyed(
                    vec![],
                    vec![("name".into(), ty.clone()), ("name".into(), Ty::String)],
                    vec![(ty.clone(), ty.clone())],
                    vec![(string("optional"), ty.clone())],
                )
                .with_origins(Some(origins.clone()))
                .with_definitions(vec![("test@run".into(), ty)]),
            ))
        };
        let made = row(param).substitute(&HashMap::from([(id, int(7))]));
        assert_eq!(made, row(int(7)));
        let Ty::Object(made) = made else { panic!() };
        assert_eq!(made.field("name"), Some((0, &int(7))));
        assert_eq!(made.last_field("name"), Some(&Ty::String));
        assert_eq!(made.optional_fields(), vec![("optional".into(), int(7))]);
        assert_eq!(made.field_origins("name"), Some(&origins[0].1));
        assert_eq!(made.definition("test@run"), Some(&int(7)));
    }

    #[test]
    fn widening_shares_unchanged_records_and_handles_all_three_field_lists() {
        let row = |ty| {
            Ty::Object(Arc::new(ObjectTy::keyed(
                Vec::new(),
                vec![("name".into(), Ty::String)],
                vec![(int(1), ty)],
                vec![(string("extra"), Ty::Bool)],
            )))
        };
        let stable = row(Ty::Int);
        assert!(stable.widening().is_none());
        let Ty::Object(original) = &stable else {
            unreachable!()
        };
        let Ty::Object(same) = stable.widen() else {
            unreachable!()
        };
        assert!(Arc::ptr_eq(original, &same));
        assert_eq!(row(int(42)).widen(), stable);
        let changed = Ty::Object(Arc::new(ObjectTy::keyed(
            Vec::new(),
            vec![("name".into(), string("Jack"))],
            vec![(int(1), int(42))],
            vec![(string("extra"), Ty::Literal(Literal::Bool(false)))],
        )));
        assert_eq!(changed.widen(), stable);
    }

    #[test]
    fn widening_a_literal_at_the_bottom_of_a_shared_alias_keeps_the_graph() {
        let mut ty = string("source");
        for i in 0..32 {
            let span = Span::new(gcsl2_diagnostics::FileId::from_index(i), Default::default());
            let id = DeclId::At(span, Role::Type);
            let def = Arc::new(TypeDef::new(id, "Node".into(), vec![], DefKind::Alias));
            def.set_target(ty);
            let field = || Ty::Named(Arc::new(NamedTy::new(def.clone(), vec![])));
            ty = object(&[("left", field()), ("right", field())]);
        }
        let mut widened = ty.widen();
        for _ in 1..32 {
            let Ty::Object(row) = widened else { panic!() };
            let Ty::Object(left) = &row.fields()[0].1 else {
                panic!()
            };
            let Ty::Object(right) = &row.fields()[1].1 else {
                panic!()
            };
            assert!(Arc::ptr_eq(left, right));
            widened = Ty::Object(left.clone());
        }
        assert_eq!(
            widened,
            object(&[("left", Ty::String), ("right", Ty::String)])
        );
    }

    #[test]
    fn widening_reuses_the_same_generic_arguments_and_preserves_unchanged_aliases() {
        let span = Span::new(gcsl2_diagnostics::FileId::from_index(0), Default::default());
        let t = Arc::new(TypeVar::new(DeclId::At(span, Role::Param), "T".into()));
        let def = Arc::new(TypeDef::new(
            DeclId::At(span, Role::Type),
            "Box".into(),
            vec![t.clone()],
            DefKind::Alias,
        ));
        def.set_target(object(&[("value", Ty::Var(t))]));
        def.check_recursion();
        let boxed = |arg| Ty::Named(Arc::new(NamedTy::new(def.clone(), vec![arg])));
        let row = object(&[
            ("one", boxed(int(1))),
            ("also", boxed(int(1))),
            ("text", boxed(string("source"))),
            ("unchanged", boxed(Ty::Int)),
        ]);
        let Ty::Object(widened) = row.widen() else {
            panic!()
        };
        let fields = widened.fields();
        let (Ty::Object(a), Ty::Object(b)) = (&fields[0].1, &fields[1].1) else {
            panic!()
        };
        assert!(Arc::ptr_eq(a, b));
        assert_eq!(fields[0].1, object(&[("value", Ty::Int)]));
        assert_eq!(fields[2].1, object(&[("value", Ty::String)]));
        assert_eq!(fields[3].1, boxed(Ty::Int));
    }

    #[test]
    fn widening_shares_unchanged_signatures_and_only_widens_the_result() {
        let list = |ty| Ty::List(Arc::new(ty));
        let original = function(&[int(1)], list(Ty::Int), false);
        let literal = function(&[int(1)], list(int(2)), false);
        assert_eq!(literal.widen(), original);
        let (Ty::Function(before), Ty::Function(after)) = (&original, original.widen()) else {
            unreachable!()
        };
        assert!(Arc::ptr_eq(before, &after));
    }

    #[test]
    fn callables() {
        let unordered = function(&[Ty::Int], Ty::Int, false);
        let ordered = function(&[Ty::Int], Ty::Int, true);
        assert!(unordered.fits(&ordered));
        assert!(!ordered.fits(&unordered));
        // Parameters fit the other way round.
        let takes_any_number = function(&[Ty::union([Ty::Int, Ty::Float])], int(1), false);
        assert!(takes_any_number.fits(&unordered));
        assert!(!unordered.fits(&takes_any_number));
        assert_eq!(unordered.to_string(), "(Int): Int");
        assert_eq!(ordered.to_string(), "(Int) -> Int");
        assert_eq!(
            Ty::union([unordered, Ty::None]).to_string(),
            "((Int): Int) | None"
        );
    }

    #[test]
    fn only_a_first_default_can_still_fit_a_positional_parameter() {
        let with_default = |params: &[Ty], index: usize| {
            let Ty::Function(mut function) = function(params, Ty::Int, false) else {
                unreachable!()
            };
            Arc::make_mut(&mut function).params[index].default = true;
            Ty::Function(function)
        };
        let required = function(&[Ty::Int], Ty::Int, false);
        let optional = with_default(&[Ty::Int], 0);
        assert!(optional.fits(&required));
        assert!(!required.fits(&optional));
        let required = function(&[Ty::Int, Ty::Int], Ty::Int, false);
        let named_only = with_default(&[Ty::Int, Ty::Int], 1);
        assert!(!named_only.fits(&required));
    }

    #[test]
    fn any_holds_everything_and_fits_only_itself() {
        assert!(Ty::Int.fits(&Ty::Any));
        assert!(object(&[]).fits(&Ty::Any));
        assert!(!Ty::Any.fits(&Ty::Int));
        assert_eq!(Ty::Any.intersect(&Ty::Int), Ty::Int);
        assert_eq!(Ty::union([Ty::Int, Ty::Any]), Ty::Any);
    }

    #[test]
    fn merging_many_origins_preserves_field_order_and_shares_unchanged_places() {
        use crate::facts::SymbolKey;

        let keys = |names: &[&str]| -> Arc<[SymbolKey]> {
            names
                .iter()
                .map(|&name| SymbolKey::BuiltIn(name.into()))
                .collect()
        };
        let shared = keys(&["q"]);
        let first: Origins = vec![("y".into(), shared.clone()), ("x".into(), keys(&["c"]))].into();
        let second: Origins = vec![("z".into(), keys(&["f"])), ("x".into(), keys(&["a"]))].into();
        let third: Origins = vec![
            ("x".into(), keys(&["a", "b"])),
            ("y".into(), shared.clone()),
        ]
        .into();
        let same = merge_origins([&first, &first].into_iter()).unwrap();
        assert!(Arc::ptr_eq(&first, &same));
        let all = merge_origins([&first, &second, &first, &third, &second].into_iter()).unwrap();
        assert_eq!(
            all.iter().map(|(name, _)| &**name).collect::<Vec<_>>(),
            ["y", "x", "z"]
        );
        assert!(Arc::ptr_eq(&all[0].1, &shared));
        assert_eq!(all[1].1, keys(&["a", "b", "c"]));
        assert_eq!(all[2].1, keys(&["f"]));
    }

    #[test]
    fn merging_origins_indexes_new_names_and_keeps_the_first_duplicate() {
        use crate::facts::SymbolKey;
        let place =
            |name: &str| -> Arc<[SymbolKey]> { Arc::from([SymbolKey::BuiltIn(name.into())]) };
        let first: Origins = Arc::from([
            ("x".into(), place("first")),
            ("x".into(), place("shadowed")),
        ]);
        let added: Origins = (0..64)
            .map(|i| (format!("f{i}").into(), place("source")))
            .collect();
        let mut later: Vec<_> = added
            .iter()
            .rev()
            .map(|(name, _)| (name.clone(), place("later")))
            .collect();
        later.push(("x".into(), place("later")));
        let later: Origins = later.into();
        let all = merge_origins([&first, &added, &later].into_iter()).unwrap();
        assert_eq!(all.len(), 66);
        assert_eq!(all[0].1.len(), 2);
        assert!(Arc::ptr_eq(&all[1].1, &first[1].1));
        for (i, (name, places)) in all[2..].iter().enumerate() {
            assert_eq!(name, &added[i].0);
            assert_eq!(places.len(), 2);
        }
    }

    #[test]
    fn written_unions_are_kept() {
        let written = Ty::written_union([string("debug"), Ty::String]);
        assert_eq!(written.to_string(), r#""debug" | String"#);
        assert!(string("x").fits(&written));
    }

    #[test]
    fn the_display_budget_keeps_all_literal_alternatives() {
        let ty = Ty::written_union((0..2048).map(int));
        let expected = (0..2048)
            .map(|n| n.to_string())
            .collect::<Vec<_>>()
            .join(" | ");
        assert_eq!(ty.to_string(), expected);
    }

    #[test]
    fn a_union_of_many_literals_is_quick() {
        let members: Vec<Ty> = (0..20_000).map(|n| string(&format!("item {n}"))).collect();
        let start = std::time::Instant::now();
        let union = Ty::union(members.iter().cloned().chain(members.iter().cloned()));
        assert_eq!(union.members().len(), 20_000);
        assert!(start.elapsed() < std::time::Duration::from_secs(2));
    }
}
