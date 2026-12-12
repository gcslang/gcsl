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
use gcsl2_runtime::{FieldName, Int, Mark, MarkId, Shape, Value};
use gcsl2_syntax::name;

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
    /// Callables.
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
    /// The types this head's type parameters take when the trait is given
    /// `args`: what a parameter written as an argument is given, and their
    /// bounds for the rest.
    pub(crate) fn instance(&self, args: &[Ty]) -> HashMap<DeclId, Ty> {
        let mut map = HashMap::new();
        for (pattern, arg) in self.args.iter().zip(args) {
            bind(pattern, arg, &self.vars, &mut map);
        }
        for var in &self.vars {
            map.entry(var.id.clone()).or_insert_with(|| var.bound());
        }
        map
    }

    /// The type this head adds to the meaning of its trait given `args`,
    /// used as `variance` says, if it adds one: the type it is for, with
    /// its type parameters given what `args` says.
    ///
    /// An argument asked for that holds a type parameter, as inside a
    /// generic function, keeps a head whose argument may share values
    /// with it, the parameter taken as any value: a value of the head's
    /// type can be given there. Its bound is not followed, since it can
    /// name this trait, as `T: Add<T, T>` does, whose meaning this is.
    pub(crate) fn kept(&self, args: &[Ty], variance: &[Variance]) -> Option<Ty> {
        let map = self.instance(args);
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
        Some(self.ty.substitute(&map))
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
                .filter_map(|head| head.kept(args, &shape.variance)),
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
    origins: Option<Origins>,
    origin_index: NameIndex,
}

/// Wide records are often queried once for every name, for example to
/// list completions or follow fields leaving a module. Index the positions
/// lazily without changing declaration order or copying names. Use a
/// separate index for origins, which may be absent, reordered or retained
/// for fields a narrowed type no longer has.
#[derive(Clone, Default)]
struct NameIndex(Option<Arc<OnceLock<Box<[usize]>>>>);

impl NameIndex {
    fn new(len: usize) -> Self {
        Self((len >= 32).then(|| Arc::new(OnceLock::new())))
    }

    /// The first matching entry, including when an unfinished program
    /// declares the same name more than once.
    fn position<T>(&self, entries: &[(Arc<str>, T)], name: &str) -> Option<usize> {
        let Some(index) = &self.0 else {
            return entries.iter().position(|(key, _)| &**key == name);
        };
        let order = index.get_or_init(|| {
            let mut order: Vec<_> = (0..entries.len()).collect();
            order.sort_by_key(|&i| &entries[i].0);
            order.into_boxed_slice()
        });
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

impl PartialEq for ObjectTy {
    fn eq(&self, other: &Self) -> bool {
        self.fields == other.fields
            && self.spreads == other.spreads
            && self.keyed == other.keyed
            && self.rests == other.rests
            && self.definitions == other.definitions
    }
}

impl Eq for ObjectTy {}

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

/// Where the field `name` was written, as `origins` says.
pub(crate) fn origins_of<'a>(
    origins: &'a Origins,
    name: &str,
) -> Option<&'a Arc<[crate::facts::SymbolKey]>> {
    origins
        .iter()
        .find_map(|(field, places)| (**field == *name).then_some(places))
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
    for source in rest {
        for (name, places) in source.iter() {
            match merged.iter_mut().find(|(field, ..)| *field == name) {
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
            fields,
            spreads,
            keyed,
            rests,
            definitions: Vec::new(),
            origins: None,
            origin_index: NameIndex::default(),
        }
    }

    /// This type with `fields` in place of its own, and the same spreads,
    /// keys, types for other fields, definitions and origins.
    pub fn with_fields(&self, fields: Vec<(Arc<str>, Ty)>) -> Self {
        Self {
            field_index: NameIndex::new(fields.len()),
            fields,
            spreads: self.spreads.clone(),
            keyed: self.keyed.clone(),
            rests: self.rests.clone(),
            definitions: self.definitions.clone(),
            origins: self.origins.clone(),
            origin_index: self.origin_index.clone(),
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
        self.origins.as_ref()
    }

    /// Where its field `name` was written, if that is known.
    pub fn field_origins(&self, name: &str) -> Option<&Arc<[crate::facts::SymbolKey]>> {
        let origins = self.origins.as_ref()?;
        let i = self.origin_index.position(origins, name)?;
        Some(&origins[i].1)
    }

    /// This type, with `origins` for where its fields were written.
    pub(crate) fn with_origins(mut self, origins: Option<Origins>) -> Self {
        self.set_origins(origins);
        self
    }

    fn set_origins(&mut self, origins: Option<Origins>) {
        self.origin_index = NameIndex::new(origins.as_ref().map_or(0, |fields| fields.len()));
        self.origins = origins;
    }

    /// This type, made from `from`, with its origins and the definitions
    /// its objects hold.
    pub(crate) fn carrying(mut self, from: &ObjectTy) -> Self {
        if self.definitions.is_empty() {
            self.definitions.clone_from(&from.definitions);
        }
        match &from.origins {
            None => self,
            Some(origins) => self.with_origins(Some(origins.clone())),
        }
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
        let mut found: Vec<(Arc<str>, Ty)> = Vec::new();
        for (key, value) in &self.rests {
            for member in key.members().iter() {
                if let Ty::Literal(Literal::String(name)) = member
                    && self.field(name).is_none()
                    && !found.iter().any(|(listed, _)| listed == name)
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
    FieldName::named(name.clone(), name::display(name).into())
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
}

impl Throws {
    /// Throwing nothing.
    pub fn nothing() -> Arc<Self> {
        Arc::new(Self {
            errors: Ty::Never,
            params: Vec::new(),
        })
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
        function_fits(self, other, &mut |a, b| a.fits(b))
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
                    call_only: matches!(param.ty, Ty::Function(_))
                        && !param.escaping
                        && !param.rest,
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
/// `theirs` is expected, with `fits` telling whether one type fits
/// another. Parameters fit the other way round: every argument the other
/// takes must fit this one's parameter. This one may have more
/// parameters, if they have defaults.
fn function_fits(mine: &FnTy, theirs: &FnTy, fits: &mut dyn FnMut(&Ty, &Ty) -> bool) -> bool {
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
                        && (theirs.name.is_none() || theirs.name == mine.name)
                        && (!theirs.default || mine.default)
                        && (!theirs.allows_position(index) || mine.allows_position(index))
                        && fits(&theirs.ty, &mine.ty)
                }
                // An extra parameter must have a default, and must not take a
                // state that a call through the other type would not give.
                None => {
                    mine.default
                        && !(matches!(mine.ty, Ty::Function(_)) && !mine.escaping && !mine.rest)
                }
            });
    params_fit && fits(&mine.result, &theirs.result) && throws_fit(mine, theirs, fits)
}

/// Whether what a callable of type `mine` throws fits what one of type
/// `theirs` may: anything, if `theirs` does not say, and otherwise only
/// errors it lists. A callable that does not say, or throws what its
/// callable parameters' arguments do, can throw anything.
fn throws_fit(mine: &FnTy, theirs: &FnTy, fits: &mut dyn FnMut(&Ty, &Ty) -> bool) -> bool {
    let Some(theirs) = &theirs.throws else {
        return true;
    };
    let anything = |errors: &Ty| {
        errors.members().iter().any(|member| {
            matches!(member, Ty::Named(named) if matches!(named.def.kind, DefKind::Enum { .. }))
        })
    };
    match &mine.throws {
        Some(mine) if mine.params.is_empty() => fits(&mine.errors, &theirs.errors),
        _ => anything(&theirs.errors),
    }
}

/// A note on why a callable of type `value` does not fit `expected`, if
/// it is because a callable parameter of one is `escaping` and the other's
/// is call-only, or because it is a lambda checked at each call.
pub(crate) fn escaping_note(value: &Ty, expected: &Ty) -> Option<&'static str> {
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
    value
        .params
        .iter()
        .zip(&expected.params)
        .any(|(mine, theirs)| mine.escaping != theirs.escaping)
        .then_some(
            "a call-only parameter and an `escaping` one are called differently, so a callable with one does not fit a type with the other",
        )
}

/// Whether a value of type `ty` can be, or hold, a lambda checked at each
/// call.
pub(crate) fn has_lambda(ty: &Ty) -> bool {
    has_lambda_in(ty, &mut Vec::new())
}

/// [`has_lambda`], with the aliases that refer to themselves already
/// looked inside in `seen`: what one holds when it comes round again, it
/// held the first time.
fn has_lambda_in(ty: &Ty, seen: &mut Vec<Ty>) -> bool {
    if let Ty::Named(named) = ty
        && named.def.is_alias()
    {
        if named.def.is_recursive() {
            if seen.contains(ty) {
                return false;
            }
            seen.push(ty.clone());
        }
        return has_lambda_in(named.payload(), seen);
    }
    match ty {
        Ty::Lambda(_) => true,
        Ty::Union(members) | Ty::Tuple(members) => {
            members.iter().any(|member| has_lambda_in(member, seen))
        }
        Ty::List(element) => has_lambda_in(element, seen),
        Ty::Object(object) => object
            .fields()
            .iter()
            .any(|(_, field)| has_lambda_in(field, seen)),
        _ => false,
    }
}

/// If a named field has a different literal in every row, none of the
/// records can absorb another. No sorting or origin merging is needed.
/// Inspect columns in place so even wide rows cost at most one pass over
/// their fields. A different field order falls back to structural fitting.
fn disjoint_records(members: &[Ty]) -> bool {
    let Some(Ty::Object(first)) = members.first() else {
        return false;
    };
    let mut values = HashSet::new();
    first
        .fields()
        .iter()
        .enumerate()
        .any(|(index, (name, ty))| {
            if !matches!(ty, Ty::Literal(_)) {
                return false;
            }
            values.clear();
            members.iter().all(|member| {
                let Ty::Object(object) = member else {
                    return false;
                };
                let Some((field, Ty::Literal(value))) = object.fields().get(index) else {
                    return false;
                };
                object.is_plain() && field == name && values.insert(value)
            })
        })
}

/// Candidate holders for records with the same literal discriminants.
/// Both lists are in source order so the earliest surviving holder gets
/// the field origins of a dropped row.
#[derive(Default)]
struct RecordGroup {
    all: Vec<usize>,
    wider: Vec<usize>,
}

/// Two literal records can absorb one another only if their fields and
/// values agree in any order. Literal tuples require the same order.
/// Keep the first such member. With many wider records, also partition
/// the search by the fields that are *always* discriminants.
#[derive(Default)]
struct RecordIndex {
    rows: Vec<RecordRow>,
    groups: Vec<RecordGroup>,
}

struct RecordRow {
    first: Option<usize>,
    group: usize,
}

/// Discriminants whose strict fitting is equality. Plain nested records
/// ignore field order, tuples keep item order. Inspect only one level of
/// small composite fields so repeated references to a large shared type
/// don't expand it into a key for every row.
#[derive(PartialEq, Eq, Hash)]
enum Discriminant<'a> {
    Scalar(Option<&'a Literal>),
    Record(Vec<(&'a str, Option<&'a Literal>)>),
    Tuple(Vec<Option<&'a Literal>>),
    Ignored,
}

impl ObjectTy {
    /// Equal receivers have the same field order and discriminants.
    /// Full equality in each bucket resolves wider fields, definitions
    /// and the order of nested fields.
    pub(crate) fn receiver_key(&self) -> impl Eq + std::hash::Hash + '_ {
        self.fields
            .iter()
            .map(|(name, ty)| (name, Discriminant::of(ty).unwrap_or(Discriminant::Ignored)))
            .collect::<Vec<_>>()
    }
}

impl<'a> Discriminant<'a> {
    fn of(ty: &'a Ty) -> Option<Self> {
        const MAX_ITEMS: usize = 32;
        fn scalar(ty: &Ty) -> Option<Option<&Literal>> {
            match ty {
                Ty::Literal(value) => Some(Some(value)),
                Ty::None => Some(None),
                _ => None,
            }
        }
        match ty {
            Ty::Object(row)
                if row.is_plain()
                    && row.definitions.is_empty()
                    && row.fields.len() <= MAX_ITEMS =>
            {
                let mut fields = Vec::with_capacity(row.fields.len());
                for (name, ty) in &row.fields {
                    fields.push((&**name, scalar(ty)?));
                }
                sort_record(&mut fields)?;
                Some(Self::Record(fields))
            }
            Ty::Tuple(items) if items.len() <= MAX_ITEMS => Some(Self::Tuple(
                items.iter().map(scalar).collect::<Option<_>>()?,
            )),
            _ => scalar(ty).map(Self::Scalar),
        }
    }
}

/// A repeated field name prevents inferring equal shapes from strict
/// fitting, since lookup resolves it to the first occurrence.
fn sort_record<T>(fields: &mut [(&str, T)]) -> Option<()> {
    fields.sort_unstable_by_key(|&(name, _)| name);
    (!fields.windows(2).any(|pair| pair[0].0 == pair[1].0)).then_some(())
}

impl RecordIndex {
    fn new(members: &[(usize, Ty)]) -> Self {
        if members.len() < 16
            || !members
                .iter()
                .any(|(_, ty)| matches!(ty, Ty::Object(_) | Ty::Tuple(_)))
        {
            return Self::default();
        }
        let mut exact = HashMap::new();
        let mut tuples = HashMap::new();
        let mut rows = Vec::with_capacity(members.len());
        let mut wider = 0;
        for (i, (_, ty)) in members.iter().enumerate() {
            let first = match ty {
                Ty::Tuple(_) => Discriminant::of(ty).map(|key| *tuples.entry(key).or_insert(i)),
                _ => Self::key(ty, None).map(|key| *exact.entry(key).or_insert(i)),
            };
            wider += usize::from(first.is_none());
            rows.push(RecordRow { first, group: 0 });
        }
        drop((exact, tuples));
        if wider >= 16
            && let Some(ids) = Self::partition(members)
        {
            for (row, id) in rows.iter_mut().zip(ids) {
                row.group = id;
            }
        }
        let mut groups = Vec::new();
        for (i, row) in rows.iter().enumerate() {
            if row.group == groups.len() {
                groups.push(RecordGroup::default());
            }
            if wider > 0 {
                groups[row.group].all.push(i);
            }
            if row.first.is_none() {
                groups[row.group].wider.push(i);
            }
        }
        Self { rows, groups }
    }

    /// Without a mask, accept only exact literal rows. With one, ignore
    /// definitions and the values of masked fields. Fitting checks them.
    fn key<'a>(
        ty: &'a Ty,
        mask: Option<&HashSet<&str>>,
    ) -> Option<Vec<(&'a str, Discriminant<'a>)>> {
        let Ty::Object(row) = ty else { return None };
        if !row.is_plain() || (mask.is_none() && !row.definitions.is_empty()) {
            return None;
        }
        let mut key = Vec::with_capacity(row.fields.len());
        for (name, ty) in &row.fields {
            let value = if mask.is_some_and(|wide| wide.contains(&**name)) {
                Discriminant::Ignored
            } else {
                Discriminant::of(ty)?
            };
            key.push((&**name, value));
        }
        sort_record(&mut key)?;
        Some(key)
    }

    /// Strict fitting between plain records requires the same field names.
    /// For a name that holds only discriminants, these must agree as well.
    /// Disregard a column as soon as *any* row has a wider type there. Even
    /// an alias, an error or a nested object can then use ordinary fitting.
    fn partition(members: &[(usize, Ty)]) -> Option<Vec<usize>> {
        let mut wide = HashSet::new();
        for (_, ty) in members {
            if matches!(ty, Ty::None) {
                continue;
            }
            let Ty::Object(row) = ty else { return None };
            if !row.is_plain() {
                return None;
            }
            for (name, value) in &row.fields {
                if Discriminant::of(value).is_none() {
                    wide.insert(&**name);
                }
            }
        }
        let mut by_key = HashMap::new();
        let mut group = Vec::with_capacity(members.len());
        for (_, ty) in members {
            // Neither a plain object nor `none` can absorb the other.
            let key = match ty {
                Ty::None => None,
                _ => Some(Self::key(ty, Some(&wide))?),
            };
            let next = by_key.len();
            group.push(*by_key.entry(key).or_insert(next));
        }
        Some(group)
    }

    /// A later identical row cannot absorb the first and will itself
    /// be dropped. When placing origins, a surviving first row must also
    /// precede every other possible holder, or it too would have dropped.
    fn find(&self, index: usize, len: usize, matches: impl Fn(usize) -> bool) -> Option<usize> {
        let Some(row) = self.rows.get(index) else {
            return (0..len).find(|&i| matches(i));
        };
        let group = &self.groups[row.group];
        if let Some(first) = row.first {
            std::iter::once(first)
                .chain(group.wider.iter().copied())
                .find(|&i| matches(i))
        } else {
            group.all.iter().copied().find(|&i| matches(i))
        }
    }

    /// Simplifies the nonliteral members in place. Keep original indices
    /// until every dropped row has contributed its field origins.
    fn simplify(&self, members: &mut Vec<(usize, Ty)>) {
        let mut absorbed = Vec::with_capacity(members.len());
        for (position, (_, member)) in members.iter().enumerate() {
            // Drop a member that fits inside another, keeping the first of
            // two equal ones.
            let holder = self.find(position, members.len(), |i| {
                let other = &members[i].1;
                i != position
                    && member.fits_strictly(other)
                    && (!other.fits_strictly(member) || i < position)
            });
            absorbed.push(holder.is_some());
        }
        // Where a dropped object's fields were written is where those of
        // the object that holds it could have been.
        let mut placed: HashMap<usize, Vec<Origins>> = HashMap::new();
        for (position, &dropped) in absorbed.iter().enumerate() {
            let member = &members[position].1;
            let Ty::Object(object) = member else { continue };
            let Some(origins) = &object.origins else {
                continue;
            };
            if !dropped {
                continue;
            }
            let index = self.find(position, members.len(), |i| {
                !absorbed[i]
                    && matches!(members[i].1, Ty::Object(_))
                    && member.fits_strictly(&members[i].1)
            });
            if let Some(i) = index {
                placed.entry(i).or_default().push(origins.clone());
            }
        }
        for (i, sources) in placed {
            let Ty::Object(holder) = &mut members[i].1 else {
                unreachable!()
            };
            let origins = merge_origins(holder.origins.iter().chain(&sources));
            Arc::make_mut(holder).set_origins(origins);
        }
        let mut absorbed = absorbed.into_iter();
        members.retain(|_| !absorbed.next().expect("each member was considered"));
    }
}

impl Ty {
    /// The empty object's type, `{}`.
    pub fn empty_object() -> Self {
        Ty::Object(Arc::new(ObjectTy::new(Vec::new())))
    }

    /// The union of `members`, simplified: nested unions are flattened,
    /// `Never` and repeats are dropped, and so is any member that fits
    /// inside another, where an object only fits inside one with the same
    /// fields. A union with an error in it is an error.
    ///
    /// Literal types are told apart by hashing, so a union of thousands of
    /// literals, as a long list literal's items make, is quick to build.
    pub fn union(members: impl IntoIterator<Item = Ty>) -> Ty {
        let mut flat: Vec<Ty> = Vec::new();
        for member in members {
            match member {
                Ty::Union(inner) => flat.extend(inner.iter().cloned()),
                Ty::Error => return Ty::Error,
                Ty::Never => {}
                other => flat.push(other),
            }
        }
        let flat = join_implicit(flat);
        if flat.len() >= 16 && disjoint_records(&flat) {
            return Ty::Union(flat.into());
        }
        // Literals once each; other members compared with each other.
        let mut literals: Vec<(usize, Ty)> = Vec::new();
        let mut seen: HashSet<Literal> = HashSet::new();
        let mut others: Vec<(usize, Ty)> = Vec::new();
        for (index, member) in flat.into_iter().enumerate() {
            match member {
                Ty::Literal(literal) => {
                    if seen.insert(literal.clone()) {
                        literals.push((index, Ty::Literal(literal)));
                    }
                }
                other => others.push((index, other)),
            }
        }
        // `true | false` is `Bool`.
        if seen.contains(&Literal::Bool(true)) && seen.contains(&Literal::Bool(false)) {
            let at = literals
                .iter()
                .find(|(_, ty)| matches!(ty, Ty::Literal(Literal::Bool(_))))
                .map_or(0, |(index, _)| *index);
            others.push((at, Ty::Bool));
        }
        RecordIndex::new(&others).simplify(&mut others);
        let mut kept = others;
        kept.reserve(literals.len());
        let others_kept = kept.len();
        for (index, literal) in literals {
            if !kept[..others_kept]
                .iter()
                .any(|(_, other)| literal.fits_strictly(other))
            {
                kept.push((index, literal));
            }
        }
        kept.sort_by_key(|(index, _)| *index);
        let mut kept: Vec<Ty> = kept.into_iter().map(|(_, ty)| ty).collect();
        match kept.len() {
            0 => Ty::Never,
            1 => kept.pop().expect("one member"),
            _ => Ty::Union(kept.into()),
        }
    }

    /// The union of `members` as written: nested unions are flattened, and
    /// nothing else is simplified, so that the type is shown as written. A
    /// union with an error in it is an error.
    pub fn written_union(members: impl IntoIterator<Item = Ty>) -> Ty {
        let mut flat: Vec<Ty> = Vec::new();
        for member in members {
            match member {
                Ty::Union(inner) => flat.extend(inner.iter().cloned()),
                Ty::Error => return Ty::Error,
                other => flat.push(other),
            }
        }
        match flat.len() {
            0 => Ty::Never,
            1 => flat.pop().expect("one member"),
            _ => Ty::Union(flat.into()),
        }
    }

    /// The type's members: those of a union, or the type itself. `Never`
    /// has none. An alias's are those of the type it names, and a member
    /// of a union that is an alias is replaced by its own members.
    pub fn members(&self) -> Cow<'_, [Ty]> {
        match self.unfold() {
            Ty::Union(members) => {
                let aliased = members
                    .iter()
                    .any(|member| matches!(member, Ty::Named(named) if named.def.is_alias()));
                if !aliased {
                    return Cow::Borrowed(members);
                }
                let mut flat = Vec::with_capacity(members.len());
                for member in members.iter() {
                    flat.extend(member.members().iter().cloned());
                }
                Cow::Owned(flat)
            }
            Ty::Never => Cow::Borrowed(&[]),
            other => Cow::Borrowed(std::slice::from_ref(other)),
        }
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
        match self.unfold() {
            Ty::Named(named) => named.payload().operational(),
            Ty::Var(var) => var.bound().operational(),
            Ty::Union(members) => Ty::union(members.iter().map(Ty::operational)),
            other => other.clone(),
        }
    }

    /// The type with each type parameter in `map`, by its identity,
    /// replaced by the type it maps to.
    pub fn substitute(&self, map: &HashMap<DeclId, Ty>) -> Ty {
        let each = |ty: &Ty| ty.substitute(map);
        match self {
            Ty::Var(var) => map.get(&var.id).cloned().unwrap_or_else(|| self.clone()),
            Ty::List(element) => Ty::List(Arc::new(each(element))),
            Ty::Tuple(items) => Ty::Tuple(items.iter().map(each).collect()),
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
                let pairs = |pairs: &[(Ty, Ty)]| -> Vec<(Ty, Ty)> {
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
                        let escaping = param.escaping
                            || (!matches!(param.ty, Ty::Function(_))
                                && matches!(ty, Ty::Function(_)));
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
        // A part that holds no use is shared as it is, rather than copied.
        if !self.holds_uses() {
            return self.clone();
        }
        let each = Ty::with_fresh_uses;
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
            Ty::Object(object) => {
                let pairs = |pairs: &[(Ty, Ty)]| -> Vec<(Ty, Ty)> {
                    pairs
                        .iter()
                        .map(|(key, ty)| (each(key), each(ty)))
                        .collect()
                };
                Ty::Object(Arc::new(ObjectTy {
                    field_index: object.field_index.clone(),
                    origin_index: object.origin_index.clone(),
                    fields: object
                        .fields
                        .iter()
                        .map(|(name, ty)| (name.clone(), each(ty)))
                        .collect(),
                    spreads: object.spreads.iter().map(each).collect(),
                    keyed: pairs(&object.keyed),
                    rests: pairs(&object.rests),
                    definitions: object
                        .definitions
                        .iter()
                        .map(|(key, ty)| (key.clone(), each(ty)))
                        .collect(),
                    origins: object.origins.clone(),
                }))
            }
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
                    Arc::new(Throws {
                        errors: each(&throws.errors),
                        params: throws.params.clone(),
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
        let mut vars: Vec<DeclId> = Vec::new();
        self.each_var(&mut |var| {
            if !vars.contains(&var.id) {
                vars.push(var.id.clone());
            }
        });
        let map: HashMap<DeclId, Ty> = vars.into_iter().map(|id| (id, Ty::Any)).collect();
        self.substitute(&map)
    }

    /// Calls `found` with each type parameter this type holds, anywhere in
    /// it but a declared type's meaning.
    fn each_var(&self, found: &mut dyn FnMut(&Arc<TypeVar>)) {
        match self {
            Ty::Var(var) => found(var),
            Ty::Named(named) => named.args.iter().for_each(|arg| arg.each_var(found)),
            Ty::List(inner) | Ty::Type(inner) | Ty::Exact(inner) => inner.each_var(found),
            Ty::Tuple(items) | Ty::Union(items) => {
                items.iter().for_each(|item| item.each_var(found))
            }
            Ty::Object(object) => {
                for (_, ty) in object.fields.iter() {
                    ty.each_var(found);
                }
                for spread in object.spreads.iter() {
                    spread.each_var(found);
                }
                for (key, ty) in object.keyed.iter().chain(&object.rests) {
                    key.each_var(found);
                    ty.each_var(found);
                }
            }
            Ty::Function(function) => {
                for param in &function.params {
                    param.ty.each_var(found);
                }
                function.result.each_var(found);
            }
            _ => {}
        }
    }

    /// Whether this type holds a type parameter, anywhere in it but a
    /// declared type's meaning.
    pub(crate) fn holds_var(&self) -> bool {
        match self {
            Ty::Var(_) => true,
            Ty::Named(named) => named.args.iter().any(Ty::holds_var),
            Ty::List(inner) | Ty::Type(inner) | Ty::Exact(inner) => inner.holds_var(),
            Ty::Tuple(items) | Ty::Union(items) => items.iter().any(Ty::holds_var),
            Ty::Object(object) => {
                object.fields.iter().any(|(_, ty)| ty.holds_var())
                    || object.spreads.iter().any(Ty::holds_var)
                    || object
                        .keyed
                        .iter()
                        .chain(&object.rests)
                        .any(|(key, ty)| key.holds_var() || ty.holds_var())
            }
            Ty::Function(function) => {
                function.params.iter().any(|param| param.ty.holds_var())
                    || function.result.holds_var()
            }
            _ => false,
        }
    }

    /// Whether this type names a lambda checked at each call, anywhere in
    /// it but a declared type's meaning.
    pub(crate) fn mentions_lambda(&self) -> bool {
        match self {
            Ty::Lambda(_) => true,
            Ty::Named(named) => named.args.iter().any(Ty::mentions_lambda),
            Ty::List(inner) | Ty::Type(inner) | Ty::Exact(inner) => inner.mentions_lambda(),
            Ty::Tuple(items) | Ty::Union(items) => items.iter().any(Ty::mentions_lambda),
            Ty::Object(object) => {
                object.fields.iter().any(|(_, ty)| ty.mentions_lambda())
                    || object.spreads.iter().any(Ty::mentions_lambda)
                    || object
                        .keyed
                        .iter()
                        .chain(&object.rests)
                        .any(|(key, ty)| key.mentions_lambda() || ty.mentions_lambda())
            }
            Ty::Function(function) => {
                function
                    .params
                    .iter()
                    .any(|param| param.ty.mentions_lambda())
                    || function.result.mentions_lambda()
                    || function
                        .throws
                        .as_ref()
                        .is_some_and(|throws| throws.errors.mentions_lambda())
            }
            _ => false,
        }
    }

    /// Whether this type holds a use of a declared type that
    /// [`with_fresh_uses`](Self::with_fresh_uses) makes anew.
    fn holds_uses(&self) -> bool {
        match self {
            Ty::Named(named) => !named.def.is_implicit(),
            Ty::List(inner) | Ty::Type(inner) | Ty::Exact(inner) => inner.holds_uses(),
            Ty::Tuple(items) | Ty::Union(items) => items.iter().any(Ty::holds_uses),
            Ty::Object(object) => {
                object.fields.iter().any(|(_, ty)| ty.holds_uses())
                    || object.spreads.iter().any(Ty::holds_uses)
                    || object
                        .keyed
                        .iter()
                        .chain(&object.rests)
                        .any(|(key, ty)| key.holds_uses() || ty.holds_uses())
            }
            Ty::Function(function) => {
                function.params.iter().any(|param| param.ty.holds_uses())
                    || function.result.holds_uses()
                    || function
                        .throws
                        .as_ref()
                        .is_some_and(|throws| throws.errors.holds_uses())
            }
            _ => false,
        }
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
            assumed: Vec::new(),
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
        match self {
            // An alias keeps its name unless what it names widens. One that
            // refers to itself is kept as it is, and so is a trait, whose
            // meaning holds no literal types worth widening.
            Ty::Named(named) if named.def.is_alias() => {
                if named.def.is_recursive() || named.def.is_trait() {
                    return self.clone();
                }
                let payload = named.payload();
                let widened = payload.widen();
                if widened == *payload {
                    self.clone()
                } else {
                    widened
                }
            }
            Ty::Exact(inner) => Ty::Type(inner.clone()),
            Ty::Literal(literal) => literal.base(),
            Ty::List(element) => Ty::List(Arc::new(element.widen())),
            Ty::Tuple(items) => Ty::List(Arc::new(Ty::union(items.iter().map(Ty::widen)))),
            Ty::Object(object) => {
                let widen = |pairs: &[(Ty, Ty)]| -> Vec<(Ty, Ty)> {
                    pairs
                        .iter()
                        .map(|(key, ty)| (key.clone(), ty.widen()))
                        .collect()
                };
                Ty::Object(Arc::new(
                    ObjectTy::keyed(
                        object.spreads.clone(),
                        object
                            .fields
                            .iter()
                            .map(|(name, ty)| (name.clone(), ty.widen()))
                            .collect(),
                        widen(&object.keyed),
                        widen(&object.rests),
                    )
                    .carrying(object),
                ))
            }
            Ty::Union(members) => Ty::union(members.iter().map(Ty::widen)),
            // A callable's result widens too: `() => 1` stands for callables
            // that give an `Int`.
            Ty::Function(function) => Ty::Function(Arc::new(FnTy {
                result: function.result.widen(),
                ..(**function).clone()
            })),
            other => other.clone(),
        }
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
                let origins =
                    merge_origins(objects.iter().filter_map(|object| object.origins.as_ref()));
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
        fn add(ty: &Ty, name: &str, found: &mut Vec<crate::facts::SymbolKey>, depth: usize) {
            // Aliases that name each other without end are reported where
            // they are declared.
            if depth > 32 {
                return;
            }
            match ty {
                Ty::Object(object) => match object.field_origins(name) {
                    Some(places) => found.extend(places.iter().cloned()),
                    None if object.field(name).is_none() => {
                        for spread in object.spreads.iter().rev() {
                            add(spread, name, found, depth + 1);
                        }
                    }
                    None => {}
                },
                Ty::Union(members) => {
                    for member in members.iter() {
                        add(member, name, found, depth + 1);
                    }
                }
                Ty::Named(named) => add(named.payload(), name, found, depth + 1),
                Ty::Var(var) => add(&var.bound(), name, found, depth + 1),
                _ => {}
            }
        }
        let mut found = Vec::new();
        add(self, name, &mut found, 0);
        found.sort();
        found.dedup();
        found
    }

    /// The values of this type that are also values of `pattern`.
    pub fn intersect(&self, pattern: &Ty) -> Ty {
        if matches!(self, Ty::Error) || matches!(pattern, Ty::Error) {
            return Ty::Error;
        }
        // Any value's that are also `pattern`'s are `pattern`'s, kept as
        // written: simplified, a distinct type in it would be dropped inside
        // its payload's type, and a method called on a value of it chosen
        // for the payload rather than by its mark.
        match self {
            Ty::Any => return pattern.clone(),
            Ty::Var(var) if matches!(var.bound(), Ty::Any) => return pattern.clone(),
            _ => {}
        }
        let mut kept = Vec::new();
        for member in self.members().iter() {
            for part in pattern.members().iter() {
                kept.push(intersect_member(member, part));
            }
        }
        Ty::union(kept)
    }

    /// The values of this type that are not values of `pattern`, as nearly
    /// as a type can say: `Int` without `1` is still `Int`, but `Bool`
    /// without `true` is `false`, and `{ kind: "git" | "tar" }` without `{
    /// kind: "git" }` is `{ kind: "tar" }`.
    pub fn subtract(&self, pattern: &Ty) -> Ty {
        if matches!(self, Ty::Error) || matches!(pattern, Ty::Error) {
            return Ty::Error;
        }
        let mut kept = Vec::new();
        for member in self.members().iter() {
            let expanded: Vec<Ty> = match member {
                Ty::Bool => vec![
                    Ty::Literal(Literal::Bool(true)),
                    Ty::Literal(Literal::Bool(false)),
                ],
                other => vec![other.clone()],
            };
            for part in expanded {
                if part.fits(pattern) {
                    continue;
                }
                let narrowed = pattern
                    .members()
                    .iter()
                    .fold(part, |part, pattern| subtract_object(&part, pattern));
                kept.push(narrowed);
            }
        }
        Ty::union(kept)
    }

    /// The values of this type that can equal `literal`, a literal type or
    /// `None`: an `Int` that equals `1` is `1`, but a `Float` that equals
    /// `1` is still a `Float`.
    pub fn narrow_equal(&self, literal: &Ty) -> Ty {
        let members = self.members();
        let kept = members.iter().filter_map(|member| {
            if member.fits(literal) {
                Some(member.clone())
            } else if literal.fits(member) {
                Some(literal.clone())
            } else if *member == Ty::Float && literal.num_kind().is_some() {
                Some(Ty::Float)
            } else if *member == Ty::Any {
                Some(literal.clone())
            } else {
                None
            }
        });
        Ty::union(kept.collect::<Vec<_>>())
    }

    /// Whether some value is of both types, as far as `==` is concerned:
    /// literal types are widened, and an `Int` can equal a `Float`.
    pub fn may_equal(&self, other: &Ty) -> bool {
        self.may_equal_in(other, &mut Vec::new())
    }

    /// [`Ty::may_equal`], with the pairs being worked out that enclose
    /// this one in `assumed`. An alias that refers to itself is unfolded
    /// without end, so a pair that may hold one is taken to hold while it
    /// is being worked out, and the comparison stops where it comes round.
    fn may_equal_in(&self, other: &Ty, assumed: &mut Vec<(Ty, Ty)>) -> bool {
        let unfolds = |ty: &Ty| matches!(ty, Ty::Named(_) | Ty::Union(_));
        let tracked = unfolds(self) || unfolds(other);
        if tracked {
            let pair = (self.clone(), other.clone());
            if assumed.contains(&pair) {
                return true;
            }
            assumed.push(pair);
        }
        let (mine, theirs) = (self.members(), other.members());
        let may = mine
            .iter()
            .any(|a| theirs.iter().any(|b| members_may_equal(a, b, assumed)));
        if tracked {
            assumed.pop();
        }
        may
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
        for member in self.members().iter() {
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
                Ty::Function(function) => TypeTest::Callable(Arc::new(function.shape())),
                Ty::Lambda(lambda) => TypeTest::Callable(lambda.shape.clone()),
                Ty::Named(named) => named.mark_test(),
                // Reported before a test is made: see
                // `Checker::report_indistinct`.
                Ty::Var(_) | Ty::Type(_) | Ty::Exact(_) => return None,
                Ty::Any => return None,
                Ty::Union(_) | Ty::Never | Ty::Error => {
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

/// Working out whether one type fits another.
struct Fitting {
    /// Whether an object only fits an object type with the same fields.
    strict: bool,
    /// Whether an integer fits where a float is expected.
    convert: bool,
    /// The pairs of types that refer to themselves being compared, which
    /// are taken to fit while they are: two such types fit if nothing
    /// tells them apart.
    assumed: Vec<(Ty, Ty)>,
}

impl Fitting {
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
            (Ty::Union(members), _) => members.iter().all(|member| self.fits(member, b)),
            (_, Ty::Union(members)) => members.iter().any(|member| self.fits(a, member)),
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
                let (mine, theirs) = ((**mine).clone(), (**theirs).clone());
                self.fits(&mine, &theirs) && self.fits(&theirs, &mine)
            }
            (Ty::Exact(mine) | Ty::Type(mine), Ty::Type(theirs)) => {
                let (mine, theirs) = ((**mine).clone(), (**theirs).clone());
                self.fits(&mine, &theirs)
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
                items.iter().all(|item| self.fits(item, element))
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
                        .is_some_and(|mine| self.fits(&mine, theirs))
                });
                let keyed_fit = theirs.keyed.iter().all(|(key, theirs)| {
                    mine.keyed_field(key)
                        .is_some_and(|mine| self.fits(&mine.clone(), theirs))
                });
                fields_fit
                    && keyed_fit
                    && self.rests_fit(mine, theirs)
                    && self.definitions_fit(mine, theirs)
            }
            (Ty::Function(mine), Ty::Function(theirs)) => {
                function_fits(mine, theirs, &mut |a, b| self.fits(a, b))
            }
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
    match (&base.origins, &given.origins) {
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
fn members_may_equal(a: &Ty, b: &Ty, assumed: &mut Vec<(Ty, Ty)>) -> bool {
    let nominal = |ty: &Ty| matches!(ty, Ty::Named(named) if !named.def.is_alias());
    match (a, b) {
        (Ty::Var(var), _) => var.bound().may_equal_in(b, assumed),
        (_, Ty::Var(var)) => a.may_equal_in(&var.bound(), assumed),
        // Any two types can be equal.
        (Ty::Type(_) | Ty::Exact(_), Ty::Type(_) | Ty::Exact(_)) => true,
        // Two objects can be equal unless a field both have cannot.
        (Ty::Object(mine), Ty::Object(theirs)) => mine.fields.iter().all(|(name, mine)| {
            theirs
                .lookup(name)
                .is_none_or(|theirs| mine.may_equal_in(&theirs, assumed))
        }),
        // Every value of a distinct type, an enum or a member is marked, so
        // it shares values only with a type it fits, or that fits it.
        // Two members of an implicit enum of one name can be equal if their
        // fields can.
        (Ty::Named(mine), Ty::Named(theirs))
            if (mine.def.is_implicit() || theirs.def.is_implicit())
                && same_member(&mine.def, &theirs.def) =>
        {
            mine.payload().may_equal_in(theirs.payload(), assumed)
        }
        _ if nominal(a) || nominal(b) => a.fits(b) || b.fits(a),
        _ => {
            let (a, b) = (a.widen(), b.widen());
            let numeric = |ty: &Ty| ty.num_kind().is_some();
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

/// `members`, a union's members, with the members of implicit enums that
/// share a name joined into one, whose fields take the union of their
/// types: where two meet, as the branches of an `if` do, they are one
/// member. Those whose fields have different names are kept apart, and
/// reported where they meet.
fn join_implicit(members: Vec<Ty>) -> Vec<Ty> {
    if !members
        .iter()
        .any(|member| matches!(member, Ty::Named(named) if named.def.is_implicit()))
    {
        return members;
    }
    let mut joined: Vec<Ty> = Vec::with_capacity(members.len());
    for member in members {
        let Ty::Named(named) = &member else {
            joined.push(member);
            continue;
        };
        if !named.def.is_implicit() {
            joined.push(member);
            continue;
        }
        let found = joined.iter().position(|other| {
            matches!(other, Ty::Named(other) if other.def.is_implicit()
                && same_member(&other.def, &named.def)
                && same_fields(other.payload(), named.payload()))
        });
        let Some(index) = found else {
            joined.push(member);
            continue;
        };
        let Ty::Named(other) = &joined[index] else {
            unreachable!("found above");
        };
        let payload = join_payloads(other.payload(), named.payload());
        let joined_member = NamedTy::implicit(other.def.clone(), payload, other.origin);
        joined[index] = Ty::Named(Arc::new(joined_member));
    }
    joined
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

/// Two payloads that [`same_fields`] joins: each field with the union of
/// its types.
fn join_payloads(a: &Ty, b: &Ty) -> Ty {
    match (a, b) {
        (Ty::Object(a), Ty::Object(b)) => Ty::Object(Arc::new(
            ObjectTy::new(
                a.fields
                    .iter()
                    .map(|(name, ty)| {
                        let other = b.field(name).map_or(Ty::Never, |(_, ty)| ty.clone());
                        (name.clone(), Ty::union([ty.clone(), other]))
                    })
                    .collect(),
            )
            .with_origins(merge_origins(a.origins.iter().chain(&b.origins))),
        )),
        _ => Ty::union([a.clone(), b.clone()]),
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

/// The values of `member` that are also values of `part`, neither of
/// which is a union.
fn intersect_member(member: &Ty, part: &Ty) -> Ty {
    if member.fits(part) {
        return member.clone();
    }
    if part.fits(member) {
        return part.clone();
    }
    let nominal = |ty: &Ty| matches!(ty, Ty::Named(named) if !named.def.is_alias());
    match (member, part) {
        // A type parameter's values that are also `part`'s are among its
        // bound's.
        (Ty::Var(var), _) => return var.bound().intersect(part),
        (_, Ty::Var(var)) => return member.intersect(&var.bound()),
        // A named type's values are told apart by their mark, so the
        // values of one that are also `part`'s are taken to be all of it,
        // if its payload has any in common.
        (Ty::Named(named), _) if nominal(member) => {
            return if named.payload().intersect(part) == Ty::Never {
                Ty::Never
            } else {
                member.clone()
            };
        }
        (_, Ty::Named(named)) if nominal(part) => {
            return if member.intersect(named.payload()) == Ty::Never {
                Ty::Never
            } else {
                part.clone()
            };
        }
        _ => {}
    }
    match (member, part) {
        (Ty::Bool, Ty::Bool) => Ty::Bool,
        // An object with the fields the pattern names, narrowed to it.
        (Ty::Object(object), Ty::Object(pattern)) => {
            let mut fields = object.fields.clone();
            for (name, pattern_ty) in &pattern.fields {
                let Some(field) = fields.iter_mut().find(|(field, _)| field == name) else {
                    // A field of a type parameter's value, or one a type for
                    // other fields takes, may be there.
                    if !object.spreads.is_empty() || !object.rests.is_empty() {
                        return member.clone();
                    }
                    return Ty::Never;
                };
                let narrowed = field.1.intersect(pattern_ty);
                if narrowed == Ty::Never {
                    return Ty::Never;
                }
                field.1 = narrowed;
            }
            let mut keyed = object.keyed.clone();
            for (key, pattern_ty) in &pattern.keyed {
                let Some(field) = keyed.iter_mut().find(|(field, _)| field == key) else {
                    if !object.rests.is_empty() {
                        return member.clone();
                    }
                    return Ty::Never;
                };
                let narrowed = field.1.intersect(pattern_ty);
                if narrowed == Ty::Never {
                    return Ty::Never;
                }
                field.1 = narrowed;
            }
            Ty::Object(Arc::new(
                ObjectTy::keyed(object.spreads.clone(), fields, keyed, object.rests.clone())
                    .carrying(object),
            ))
        }
        (Ty::Tuple(items), Ty::Tuple(pattern)) if items.len() == pattern.len() => {
            let items: Vec<Ty> = items
                .iter()
                .zip(pattern.iter())
                .map(|(item, pattern)| item.intersect(pattern))
                .collect();
            if items.contains(&Ty::Never) {
                Ty::Never
            } else {
                Ty::Tuple(items.into())
            }
        }
        (Ty::List(element), Ty::Tuple(pattern)) => {
            let items: Vec<Ty> = pattern
                .iter()
                .map(|pattern| element.intersect(pattern))
                .collect();
            if items.contains(&Ty::Never) {
                Ty::Never
            } else {
                Ty::Tuple(items.into())
            }
        }
        (Ty::Tuple(items), Ty::List(element)) => {
            let items: Vec<Ty> = items.iter().map(|item| item.intersect(element)).collect();
            if items.contains(&Ty::Never) {
                Ty::Never
            } else {
                Ty::Tuple(items.into())
            }
        }
        (Ty::List(a), Ty::List(b)) => Ty::List(Arc::new(a.intersect(b))),
        _ => Ty::Never,
    }
}

/// `member` without the values of `pattern`, an object type, as nearly as
/// a type can say: when the pattern differs from the member in one field,
/// that field loses the pattern's values. Otherwise `member`, unchanged.
fn subtract_object(member: &Ty, pattern: &Ty) -> Ty {
    let (Ty::Object(object), Ty::Object(pattern)) = (member, pattern) else {
        return member.clone();
    };
    let mut differing = None;
    for (name, pattern_ty) in &pattern.fields {
        let Some((index, field_ty)) = object.field(name) else {
            // The member lacks a field the pattern needs: none of its
            // values match.
            return member.clone();
        };
        if !field_ty.fits(pattern_ty) {
            if differing.is_some() {
                return member.clone();
            }
            differing = Some((index, field_ty.subtract(pattern_ty)));
        }
    }
    match differing {
        Some((_, Ty::Never)) => Ty::Never,
        Some((index, narrowed)) => {
            let mut fields = object.fields.clone();
            fields[index].1 = narrowed;
            Ty::Object(Arc::new(object.with_fields(fields)))
        }
        None => Ty::Never,
    }
}

/// Whether two list types share a value: any two do, since both hold the
/// empty list.
fn lists_may_equal(a: &Ty, b: &Ty) -> bool {
    matches!((a, b), (Ty::List(_), Ty::List(_)))
}

impl fmt::Display for Ty {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Ty::Int => f.write_str("Int"),
            Ty::Float => f.write_str("Float"),
            Ty::Bool => f.write_str("Bool"),
            Ty::String => f.write_str("String"),
            Ty::None => f.write_str("None"),
            Ty::Literal(literal) => write!(f, "{}", literal.value()),
            Ty::List(element) => write!(f, "List<{element}>"),
            Ty::Tuple(items) => {
                f.write_str("[")?;
                for (index, item) in items.iter().enumerate() {
                    if index > 0 {
                        f.write_str(", ")?;
                    }
                    write!(f, "{item}")?;
                }
                f.write_str("]")
            }
            Ty::Function(function) => write!(f, "{function}"),
            Ty::Lambda(lambda) => f.write_str(&lambda.shown),
            Ty::Any => f.write_str("Any"),
            Ty::Named(named) => {
                f.write_str(&crate::named::shown_name(&named.def.name))?;
                write_args(f, &named.args)
            }
            Ty::Var(var) => f.write_str(&name::display(&var.name)),
            Ty::Type(inner) if **inner == Ty::Any => f.write_str("Type"),
            Ty::Type(inner) => write!(f, "Type<{inner}>"),
            Ty::Exact(inner) => write!(f, "typeof {inner}"),
            Ty::Range => f.write_str("Range"),
            Ty::Bytes => f.write_str("Bytes"),
            Ty::Never => f.write_str("Never"),
            Ty::Error => f.write_str("{error}"),
            Ty::Union(members) => {
                for (index, member) in members.iter().enumerate() {
                    if index > 0 {
                        f.write_str(" | ")?;
                    }
                    // A callable's result runs to the end of the type, so a
                    // callable in a union is in parentheses.
                    match member {
                        Ty::Function(_) | Ty::Lambda(_) => write!(f, "({member})")?,
                        _ => write!(f, "{member}")?,
                    }
                }
                Ok(())
            }
            Ty::Object(object) if object.fields.is_empty() && object.is_plain() => {
                f.write_str("{}")
            }
            Ty::Object(object) => {
                f.write_str("{ ")?;
                let mut first = true;
                for spread in &object.spreads {
                    if !first {
                        f.write_str("; ")?;
                    }
                    first = false;
                    write!(f, "...{spread}")?;
                }
                for (field, ty) in &object.fields {
                    if !first {
                        f.write_str("; ")?;
                    }
                    first = false;
                    write!(f, "{}: {ty}", name::display(field))?;
                }
                for (key, ty) in &object.keyed {
                    if !first {
                        f.write_str("; ")?;
                    }
                    first = false;
                    write!(f, "[{key}]: {ty}")?;
                }
                // A type for other fields whose keys are all literals is
                // a field of each that may be absent: `port?: Int`.
                for (key, ty) in &object.rests {
                    let literals: Option<Vec<Ty>> = key
                        .members()
                        .iter()
                        .map(|member| match member {
                            Ty::Literal(_) | Ty::None => Some(member.clone()),
                            _ => None,
                        })
                        .collect();
                    match literals.filter(|literals| !literals.is_empty()) {
                        Some(literals) => {
                            for literal in literals {
                                if !first {
                                    f.write_str("; ")?;
                                }
                                first = false;
                                match literal {
                                    Ty::Literal(Literal::String(name))
                                        if !name.is_empty()
                                            && !name.contains(['`', '\n', '\r']) =>
                                    {
                                        write!(f, "{}?: {ty}", name::display(&name))?;
                                    }
                                    other => write!(f, "[{other}]?: {ty}")?,
                                }
                            }
                        }
                        None => {
                            if !first {
                                f.write_str("; ")?;
                            }
                            first = false;
                            write!(f, "[{key}]: {ty}")?;
                        }
                    }
                }
                f.write_str(" }")
            }
        }
    }
}

/// Writes `args`, the types a named type is given, in angle brackets, if
/// there are any.
fn write_args(f: &mut fmt::Formatter<'_>, args: &[Ty]) -> fmt::Result {
    if args.is_empty() {
        return Ok(());
    }
    f.write_str("<")?;
    for (index, arg) in args.iter().enumerate() {
        if index > 0 {
            f.write_str(", ")?;
        }
        write!(f, "{arg}")?;
    }
    f.write_str(">")
}

impl fmt::Display for FnTy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // A thunk is shown as it was written, unless what was found about
        // it since cannot be.
        if self.is_written_thunk() {
            return write!(f, "Thunk<{}>", self.result);
        }
        if !self.type_params.is_empty() {
            f.write_str("<")?;
            for (index, param) in self.type_params.iter().enumerate() {
                if index > 0 {
                    f.write_str(", ")?;
                }
                f.write_str(&name::display(&param.name))?;
                if param.bound() != Ty::Any {
                    write!(f, ": {}", param.bound())?;
                }
            }
            f.write_str(">")?;
        }
        f.write_str("(")?;
        for (index, param) in self.params.iter().enumerate() {
            if index > 0 {
                f.write_str(", ")?;
            }
            if param.escaping {
                f.write_str("escaping ")?;
            }
            if param.rest {
                f.write_str("...")?;
            }
            if let Some(name) = &param.name {
                write!(f, "{}: ", name::display(name))?;
            }
            write!(f, "{}", param.ty)?;
            if param.default {
                f.write_str(" = …")?;
            }
        }
        f.write_str(")")?;
        let marker = if self.ordered { " ->" } else { ":" };
        write!(f, "{marker} {}", self.result)?;
        if let Some(throws) = &self.throws
            && throws.errors != Ty::Never
        {
            write!(f, " throws {}", throws.errors)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn int(value: i64) -> Ty {
        Ty::Literal(Literal::Int(Int::from(value)))
    }

    fn string(text: &str) -> Ty {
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
    fn literals_are_shown_as_written() {
        assert_eq!(
            Ty::union([string("a\"b"), int(-3), boolean(true), Ty::None]).to_string(),
            "\"a\\\"b\" | -3 | true | None"
        );
    }

    fn object(fields: &[(&str, Ty)]) -> Ty {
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
                        object.origins().and_then(|all| origins_of(all, &name))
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
    fn record_union_preserves_discriminants_and_absorbs_covered_rows() {
        let rows: Vec<_> = (0..128)
            .map(|n| {
                object(&[
                    ("group", string("a")),
                    ("key", string(&format!("item-{n}"))),
                ])
            })
            .collect();
        assert_eq!(&*Ty::union(rows.clone()).members(), rows.as_slice());
        let broad = object(&[("group", string("a")), ("key", Ty::String)]);
        assert_eq!(
            Ty::union(rows.iter().cloned().chain([broad.clone()])),
            broad
        );
        assert_eq!(
            Ty::union(rows.iter().chain(&rows).cloned()).members().len(),
            rows.len()
        );
    }

    #[test]
    fn repeated_values_in_every_column_keep_distinct_rows_in_source_order() {
        let rows: Vec<_> = (0..64)
            .map(|n| object(&[("kind", int(n % 8)), ("id", int(n / 8))]))
            .collect();
        let duplicates = (0..64).map(|n| object(&[("id", int(n / 8)), ("kind", int(n % 8))]));
        let actual = Ty::union(rows.iter().cloned().chain(duplicates));
        assert_eq!(&*actual.members(), rows);
    }

    #[test]
    fn indexed_and_exhaustive_record_fitting_keep_the_same_field_origins() {
        // A dropped row can fit several wider rows. Rotate both those
        // holders and the exact duplicates through every position.
        let mut rows: Vec<_> = (0..32)
            .map(|n| {
                let mut fields = vec![("kind", int(n % 4)), ("id", int((n / 4) % 4))];
                if n >= 16 {
                    fields.reverse();
                }
                object(&fields)
            })
            .collect();
        rows.extend([
            object(&[("kind", int(1)), ("id", Ty::Int)]),
            object(&[("kind", Ty::Int), ("id", int(2))]),
            object(&[("kind", Ty::None), ("id", Ty::None)]),
            object(&[("kind", int(2))]),
            object(&[("id", int(2)), ("kind", int(1))]),
        ]);
        rows.push(Ty::String);
        check_record_index(rows);
    }

    #[test]
    fn short_literal_tuples_keep_order_and_check_wider_holders() {
        let mut rows = Vec::new();
        for i in 0..8 {
            rows.push(Ty::Tuple(vec![int(i), Ty::None].into()));
            rows.push(Ty::Tuple(vec![Ty::None, int(i)].into()));
        }
        rows.extend_from_within(0..4);
        assert_eq!(Ty::union(rows.clone()).members().as_ref(), &rows[..16]);
        rows.extend([
            Ty::Tuple(vec![Ty::Int, Ty::None].into()),
            Ty::Tuple(vec![int(1); 33].into()),
            Ty::List(Arc::new(Ty::Int)),
            Ty::Tuple(vec![Ty::None, Ty::Int].into()),
        ]);
        check_record_index(rows);
    }

    #[test]
    fn nested_record_and_tuple_discriminants_follow_strict_fitting() {
        let mut rows = vec![Ty::None];
        for n in 0..4 {
            let tag = int(n);
            for key in [
                object(&[("id", tag.clone()), ("note", Ty::None)]),
                object(&[("note", Ty::None), ("id", tag.clone())]),
                Ty::Tuple(vec![tag.clone(), Ty::None].into()),
                Ty::Tuple(vec![Ty::None, tag].into()),
            ] {
                for metadata in [Ty::Int, int(1)] {
                    rows.push(object(&[("kind", key.clone()), ("metadata", metadata)]));
                }
            }
        }
        let members: Vec<_> = rows.iter().cloned().enumerate().collect();
        assert_eq!(RecordIndex::new(&members).groups.len(), 13);
        check_record_index(rows.clone());
        // A wider key can absorb several records or tuples. Large or
        // deeper keys need the same conservative search.
        for key in [
            object(&[("id", Ty::Int), ("note", Ty::None)]),
            Ty::List(Arc::new(Ty::Any)),
            Ty::Tuple(vec![int(0); 33].into()),
            Ty::Tuple(vec![object(&[("x", int(1))])].into()),
            object(&[("id", int(1)), ("id", int(1))]),
        ] {
            let mut mixed = rows.clone();
            mixed.push(object(&[("kind", key), ("metadata", Ty::Int)]));
            let members: Vec<_> = mixed.iter().cloned().enumerate().collect();
            assert_eq!(RecordIndex::new(&members).groups.len(), 2);
            check_record_index(mixed);
        }
    }

    #[test]
    fn wider_records_partition_only_by_always_literal_fields() {
        let mut rows = Vec::new();
        for kind in [int(1), int(2), Ty::None] {
            for (left, right) in [
                (int(1), int(2)),
                (Ty::Int, int(2)),
                (int(1), Ty::Int),
                (Ty::None, Ty::Any),
                (Ty::Never, Ty::Int),
                (Ty::String, Ty::Error),
                (object(&[("nested", int(1))]), Ty::Int),
                (object(&[("nested", Ty::Int)]), Ty::Int),
            ] {
                let mut fields = [("kind", kind.clone()), ("left", left), ("right", right)];
                rows.push(object(&fields));
                fields.reverse();
                rows.push(object(&fields));
            }
            rows.push(object(&[("kind", kind), ("left", Ty::Int)]));
        }
        let members: Vec<_> = rows.iter().cloned().enumerate().collect();
        assert_eq!(RecordIndex::new(&members).groups.len(), 6);
        check_record_index(rows.clone());

        // Spreads, repeated names and nonobjects use the full search.
        for extra in [
            Ty::Object(Arc::new(ObjectTy::spreading(vec![Ty::Error], vec![]))),
            object(&[("kind", int(1)), ("kind", int(1))]),
            Ty::Any,
        ] {
            let mut mixed = rows.clone();
            mixed.push(extra);
            let members: Vec<_> = mixed.iter().cloned().enumerate().collect();
            assert_eq!(RecordIndex::new(&members).groups.len(), 1);
            check_record_index(mixed);
        }
    }

    fn check_record_index(mut rows: Vec<Ty>) {
        use crate::facts::SymbolKey;

        for (i, ty) in rows.iter_mut().enumerate() {
            let Ty::Object(row) = ty else { continue };
            let key = SymbolKey::BuiltIn(format!("row-{i}").into());
            let origins: Origins = vec![("kind".into(), Arc::from([key]))].into();
            Arc::make_mut(row).set_origins(Some(origins));
        }
        for _ in 0..rows.len() {
            let mut actual: Vec<_> = rows.iter().cloned().enumerate().collect();
            let mut expected = actual.clone();
            RecordIndex::default().simplify(&mut expected);
            RecordIndex::new(&actual).simplify(&mut actual);
            assert_eq!(actual, expected);
            for ((_, a), (_, b)) in actual.iter().zip(&expected) {
                assert_eq!(a.field_origins("kind"), b.field_origins("kind"));
            }
            rows.rotate_left(1);
        }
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
    fn written_unions_are_kept() {
        let written = Ty::written_union([string("debug"), Ty::String]);
        assert_eq!(written.to_string(), r#""debug" | String"#);
        assert!(string("x").fits(&written));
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
