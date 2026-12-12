//! Types as values.
//!
//! A type is a value like any other: it can be bound, passed and stored,
//! compared with `==`, and a value can be tested against one held in a
//! variable. While the program runs a type is an [`RtType`], which the
//! checker makes from the type it knows, kept as it was written so that its
//! debug form is too. A declared type is a [`TypeDef`] in the program's
//! table, which its uses refer to, so that a type can refer to itself.
//!
//! Two types are equal when they have the same values: an alias equals the
//! type it names, and a distinct type does not equal its payload.
//!
//! The operations here recurse over a type's structure. A type is written
//! in the program, or worked out by the checker from what is written, so
//! its depth is bounded by the parser's, and the unions made while the
//! program runs are flattened. A test of a value against a type follows
//! the value, whose depth nothing bounds, so it runs on the evaluator's
//! explicit stacks instead.
//!
//! Whether one type fits another also unfolds the declared types in it,
//! and a declared type can refer to itself. While a pair with a declared
//! type on either side is being worked out, it is taken to fit, so the
//! comparison stops where the pair comes round again; it is no longer taken
//! to fit once it has been worked out. The unfoldings of a type that refers
//! to itself as it is declared come round again, so the depth is bounded
//! by the number of different pairs. A generic type that refers to itself
//! given a larger type, as in `type T<X> = { next: T<List<X>>? }`, never
//! comes round, and comparing two of its uses that differ does not end:
//! this is open (PEI-1840).

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;

use crate::ir::{CallShape, Program};
use crate::key::Key;
use crate::value::{MarkId, Shape, Value};

mod inspect;
mod signature;

pub use signature::WrittenSignature;

/// A type, as a value.
#[derive(Clone, Debug)]
pub enum RtType {
    /// Every value.
    Any,
    /// No value.
    Never,
    /// Integers.
    Int,
    /// Floats.
    Float,
    /// `true` and `false`.
    Bool,
    /// Text.
    String,
    /// `none`.
    None,
    /// Ranges of integers.
    Range,
    /// `Bytes`, a type the runtime provides: see [`BuiltinType`].
    ///
    /// [`BuiltinType`]: crate::BuiltinType
    Bytes,
    /// One value: an integer, a string or a boolean, without a mark.
    Literal(Value),
    /// Lists whose items are of the type.
    List(Arc<RtType>),
    /// Lists of a known length, with a type for each item.
    Tuple(Arc<[RtType]>),
    /// Objects with these fields.
    Object(Arc<RtObject>),
    /// Callables called this way.
    Callable(Arc<RtCallable>),
    /// `Callable`, a callable of any signature.
    AnyCallable,
    /// Objects with only string keys, each mapped to the given type.
    StringMap(Arc<RtType>),
    /// The values of each member.
    Union(Arc<[RtType]>),
    /// A declared type, given types for its parameters.
    Named(Arc<RtNamed>),
    /// A member of an implicit enum, which has no declaration: its enum,
    /// its name and the type of its fields.
    Implicit(Arc<RtImplicit>),
    /// `Type<X>`: every type that fits inside `X`.
    Type(Arc<RtType>),
    /// `typeof X`: the one type `X`.
    Exact(Arc<RtType>),
    /// A parameter of the declaration whose meaning this is part of, by
    /// its position.
    Param(u32),
}

/// An object type: its fields, by key, and the types of its other fields.
#[derive(Clone, Debug)]
pub struct RtObject {
    /// Each field's key, as written, and type.
    pub fields: Vec<(Key, Arc<str>, RtType)>,
    /// The type of every other field whose key is of a type.
    pub rests: Vec<(RtType, RtType)>,
}

/// A callable type: how it is called, and its parameters' and result's
/// types, as written.
#[derive(Clone, Debug)]
pub struct RtCallable {
    /// How a callable of the type is called.
    pub shape: Arc<CallShape>,
    /// The parameters' types.
    pub params: Vec<RtType>,
    /// The result's type.
    pub result: RtType,
    /// The type as it is written.
    pub written: WrittenSignature,
}

/// A use of a declared type.
#[derive(Clone, Debug)]
pub struct RtNamed {
    /// The declaration's place in the program's table.
    pub def: u32,
    /// Its name, as it is written.
    pub name: Arc<str>,
    /// The types its parameters are given.
    pub args: Vec<RtType>,
}

/// A member of an implicit enum.
#[derive(Clone, Debug)]
pub struct RtImplicit {
    /// The enum's place in the program's table.
    pub family: u32,
    /// Its mark.
    pub mark: MarkId,
    /// Its name, including the module when known.
    pub name: Arc<str>,
    /// The type of its payload.
    pub payload: RtType,
}

/// How a document reader can use a type's attached function. A declared
/// but unusable constructor must never fall back to a raw payload.
#[derive(Clone, Debug)]
pub enum DataConstructor {
    /// A single ordinary input. Its type parameters are numbered as in
    /// the declaration of the result type, not in the function body.
    Checked {
        /// The function in the final program's globals.
        function: crate::ir::GlobalId,
        /// What the document must supply.
        input: RtType,
    },
    /// The function is not callable with a single document value.
    Unavailable,
}

/// A type declaration in the program's table.
#[derive(Clone, Debug)]
pub struct TypeDef {
    /// A document cannot construct this type directly from its payload.
    pub sealed: bool,
    /// Its name, including the module when known.
    pub name: Arc<str>,
    /// What kind of type it declares.
    pub kind: TypeDefKind,
    /// Its meaning: what an alias names, a distinct type's or a member's
    /// payload, or an enum's bound.
    pub target: RtType,
}

/// The information for applying a trait with parameters at runtime.
/// A plain trait already has its full meaning in [`TypeDef::target`].
#[derive(Clone, Debug, Default)]
pub struct InspectedTrait {
    /// In parameter order, whether a member gives out and takes in that
    /// type. An unused parameter must fit both ways.
    pub variance: Vec<(bool, bool)>,
    /// The implementations that can contribute to this trait's meaning.
    pub heads: Vec<InspectedImpl>,
}

/// The types in one generic `impl`, with its type parameters represented
/// by [`RtType::Param`]. Applying a trait never needs a method's code.
#[derive(Clone, Debug)]
pub struct InspectedImpl {
    /// Each parameter's bound, used when no argument supplies its type.
    pub bounds: Vec<RtType>,
    /// The arguments given to the trait.
    pub args: Vec<RtType>,
    /// The type the implementation is for.
    pub receiver: RtType,
}

/// What a type declaration declares.
#[derive(Clone, Debug)]
pub enum TypeDefKind {
    /// Another name for a type.
    Alias,
    /// A type whose values carry this mark.
    Distinct(MarkId),
    /// An enum, whose members' marks name this family.
    Enum(u64),
    /// A member of an enum, whose values carry this mark.
    Member {
        /// The mark.
        mark: MarkId,
        /// The enum's place in the program's table.
        family: u32,
    },
    /// An `extern type`, whose values a host makes, each a
    /// [`Value::Extern`] with this mark. It has no payload: its meaning is
    /// `Any`, since its values are values of no other type.
    Extern(MarkId),
}

#[derive(Clone, Copy)]
enum Rewrite<'a> {
    Substitute(&'a [RtType], Option<&'a Program>),
    Retable(&'a [u32]),
}

impl Rewrite<'_> {
    fn index(self, old: u32) -> u32 {
        match self {
            Self::Substitute(..) => old,
            Self::Retable(types) => types[old as usize],
        }
    }

    fn shape(self, callable: &RtCallable) -> Arc<CallShape> {
        let mut shape = callable.shape.clone();
        let Self::Substitute(args, program) = self else {
            return shape;
        };
        // A parameter written T takes a value, even when T turns out
        // to be a callable. Match the checker's FnTy substitution. No
        // hidden state slot is added to the body for this parameter.
        for (index, (ty, param)) in callable
            .params
            .iter()
            .zip(&callable.shape.params)
            .enumerate()
        {
            if !param.call_only
                && !param.escaping
                && let RtType::Param(i) = outer_type(ty, program)
                && let Some(arg) = args.get(*i as usize)
                && matches!(outer_type(arg, program), RtType::Callable(_))
            {
                Arc::make_mut(&mut shape).params[index].escaping = true;
            }
        }
        shape
    }
}

/// Follow only the head of an alias, without substituting inside a
/// callback like `type Visit<T> = (Visit<T>): T`. For an alias of a
/// parameter remember which argument it selects, not what that argument
/// was on this visit: `Id<Id<T>>` visits the same declaration twice.
fn outer_type<'a>(mut ty: &'a RtType, program: Option<&'a Program>) -> &'a RtType {
    let Some(program) = program else { return ty };
    let mut path: Vec<&RtNamed> = Vec::new();
    let mut heads: HashMap<u32, Option<usize>> = HashMap::new();
    loop {
        let (named, index) = match ty {
            RtType::Named(named) => {
                let def = program.type_def(named.def);
                if !matches!(def.kind, TypeDefKind::Alias)
                    || program.inspected_trait(named.def).is_some()
                {
                    return ty;
                }
                match heads.get(&named.def) {
                    Some(Some(index)) => (named.as_ref(), *index),
                    Some(None) => return ty,
                    None => {
                        if !matches!(def.target, RtType::Named(_) | RtType::Param(_)) {
                            return &def.target;
                        }
                        heads.insert(named.def, None);
                        path.push(named);
                        ty = &def.target;
                        continue;
                    }
                }
            }
            RtType::Param(index) => {
                let Some(named) = path.pop() else { return ty };
                heads.insert(named.def, Some(*index as usize));
                (named, *index as usize)
            }
            _ => return ty,
        };
        let Some(next) = named.args.get(index) else {
            return &RtType::Any;
        };
        ty = next;
    }
}

// The input graph stays borrowed and unchanged throughout each walk.
// Index branching nodes only once the walk outgrows a small signature.
// Crucially, a type inferred from repeated references can have far more
// paths than nodes, even when it contains no recursive declarations.
#[derive(Default)]
struct Copies {
    visits: usize,
    done: HashMap<Branch, RtType>,
}

// Key the allocation, not the slot referring to it. Otherwise each
// repeated substitution could double the number of copies of a child.
#[derive(Clone, Copy, Eq, Hash, PartialEq)]
pub(crate) enum Branch {
    Tuple(*const [RtType]),
    Union(*const [RtType]),
    Object(*const RtObject),
    Callable(*const RtCallable),
    Named(*const RtNamed),
}

#[derive(Default)]
struct Comparisons {
    visits: usize,
    seen: HashSet<(*const RtType, *const RtType)>,
}

impl RtType {
    /// The type with each parameter replaced by the type `args` gives it.
    pub fn substitute(&self, args: &[RtType]) -> RtType {
        self.substitute_in(args, None)
    }

    fn substitute_in(&self, args: &[RtType], program: Option<&Program>) -> RtType {
        if args.is_empty() {
            return self.clone();
        }
        self.rewrite(Rewrite::Substitute(args, program), &mut Copies::default())
    }

    /// Remap type declarations when moving a fragment to another table.
    /// See [`crate::ir::Fragment::retabled`].
    pub(crate) fn retabled(&self, types: &[u32]) -> RtType {
        self.rewrite(Rewrite::Retable(types), &mut Copies::default())
    }

    pub(crate) fn branch(&self) -> Option<Branch> {
        Some(match self {
            Self::Tuple(items) => Branch::Tuple(Arc::as_ptr(items)),
            Self::Union(items) => Branch::Union(Arc::as_ptr(items)),
            Self::Object(object) => Branch::Object(Arc::as_ptr(object)),
            Self::Callable(function) => Branch::Callable(Arc::as_ptr(function)),
            Self::Named(named) => Branch::Named(Arc::as_ptr(named)),
            _ => return None,
        })
    }

    fn rewrite(&self, rewrite: Rewrite<'_>, copies: &mut Copies) -> RtType {
        copies.visits += 1;
        if copies.visits > 32
            && let Some(key) = self.branch()
            && let Some(copy) = copies.done.get(&key)
        {
            return copy.clone();
        }
        let mut each = |ty: &RtType| ty.rewrite(rewrite, copies);
        let copy = match self {
            RtType::List(element) => RtType::List(Arc::new(each(element))),
            RtType::StringMap(element) => RtType::StringMap(Arc::new(each(element))),
            RtType::Tuple(items) => RtType::Tuple(items.iter().map(&mut each).collect()),
            RtType::Union(members) => RtType::Union(members.iter().map(&mut each).collect()),
            RtType::Object(object) => RtType::Object(Arc::new(RtObject {
                fields: object
                    .fields
                    .iter()
                    .map(|(key, written, ty)| (key.clone(), written.clone(), each(ty)))
                    .collect(),
                rests: object
                    .rests
                    .iter()
                    .map(|(key, ty)| (each(key), each(ty)))
                    .collect(),
            })),
            RtType::Callable(callable) => RtType::Callable(Arc::new(RtCallable {
                shape: rewrite.shape(callable),
                params: callable.params.iter().map(&mut each).collect(),
                result: each(&callable.result),
                written: callable.written.clone(),
            })),
            RtType::Named(named) => RtType::Named(Arc::new(RtNamed {
                def: rewrite.index(named.def),
                name: named.name.clone(),
                args: named.args.iter().map(&mut each).collect(),
            })),
            RtType::Implicit(member) => RtType::Implicit(Arc::new(RtImplicit {
                family: rewrite.index(member.family),
                mark: member.mark.clone(),
                name: member.name.clone(),
                payload: each(&member.payload),
            })),
            RtType::Type(inner) => RtType::Type(Arc::new(each(inner))),
            RtType::Exact(inner) => RtType::Exact(Arc::new(each(inner))),
            RtType::Param(index) => match rewrite {
                Rewrite::Substitute(args, _) => {
                    args.get(*index as usize).cloned().unwrap_or(RtType::Any)
                }
                Rewrite::Retable(_) => self.clone(),
            },
            other => other.clone(),
        };
        if copies.visits > 32
            && let Some(key) = self.branch()
        {
            copies.done.insert(key, copy.clone());
        }
        copy
    }

    /// The union of `members`, flattened.
    pub fn union(members: impl IntoIterator<Item = RtType>) -> RtType {
        let mut flat = Vec::new();
        for member in members {
            match member {
                RtType::Union(inner) => flat.extend(inner.iter().cloned()),
                other => flat.push(other),
            }
        }
        match flat.len() {
            0 => RtType::Never,
            1 => flat.pop().expect("one member"),
            _ => RtType::Union(flat.into()),
        }
    }

    /// Whether the two are written the same: the same declarations, given
    /// the same types, put together the same way. Such types fit each
    /// other; two that are not the same may still have the same values.
    pub fn same(&self, other: &RtType) -> bool {
        self.same_in(other, &mut Comparisons::default())
    }

    fn same_in(&self, other: &RtType, compared: &mut Comparisons) -> bool {
        use RtType as T;
        // All comparisons below are conjunctive. A failed pair ends the
        // entire walk, so every pair revisited has already succeeded.
        compared.visits += 1;
        if compared.visits > 32 && self.branch().is_some() && !compared.seen.insert((self, other)) {
            return true;
        }
        let mut all = |mine: &[RtType], theirs: &[RtType]| {
            mine.len() == theirs.len()
                && mine.iter().zip(theirs).all(|(a, b)| a.same_in(b, compared))
        };
        match (self, other) {
            (T::Any, T::Any)
            | (T::AnyCallable, T::AnyCallable)
            | (T::Never, T::Never)
            | (T::Int, T::Int)
            | (T::Float, T::Float)
            | (T::Bool, T::Bool)
            | (T::String, T::String)
            | (T::None, T::None)
            | (T::Range, T::Range)
            | (T::Bytes, T::Bytes) => true,
            (T::Literal(mine), T::Literal(theirs)) => crate::eval::values_equal(mine, theirs),
            (T::List(mine), T::List(theirs))
            | (T::StringMap(mine), T::StringMap(theirs))
            | (T::Type(mine), T::Type(theirs))
            | (T::Exact(mine), T::Exact(theirs)) => mine.same_in(theirs, compared),
            (T::Tuple(mine), T::Tuple(theirs)) | (T::Union(mine), T::Union(theirs)) => {
                all(mine, theirs)
            }
            (T::Object(mine), T::Object(theirs)) => {
                Arc::ptr_eq(mine, theirs)
                    || (mine.fields.len() == theirs.fields.len()
                        && mine.rests.len() == theirs.rests.len()
                        && mine.fields.iter().zip(&theirs.fields).all(
                            |((mine, _, a), (theirs, _, b))| {
                                mine.same(theirs) && a.same_in(b, compared)
                            },
                        )
                        && mine
                            .rests
                            .iter()
                            .zip(&theirs.rests)
                            .all(|((mine, a), (theirs, b))| {
                                mine.same_in(theirs, compared) && a.same_in(b, compared)
                            }))
            }
            (T::Callable(mine), T::Callable(theirs)) => {
                Arc::ptr_eq(mine, theirs)
                    || (mine.shape == theirs.shape
                        && all(&mine.params, &theirs.params)
                        && mine.result.same_in(&theirs.result, compared))
            }
            (T::Named(mine), T::Named(theirs)) => {
                mine.def == theirs.def && all(&mine.args, &theirs.args)
            }
            (T::Implicit(mine), T::Implicit(theirs)) => {
                mine.family == theirs.family
                    && mine.mark == theirs.mark
                    && mine.payload.same_in(&theirs.payload, compared)
            }
            _ => false,
        }
    }
}

impl Program {
    /// The static types of a viewed object's fields, in the order of its
    /// actual keys. This only tests keys, which are already computed. A
    /// field unknown at this boundary has type `Any`, even if computed.
    pub fn field_types<'a>(
        &'a self,
        ty: &'a RtType,
        shape: &'a Shape,
    ) -> impl Iterator<Item = RtType> + 'a {
        // Fixed records usually have their declared layout. On a mismatch
        // map the declared fields to the actual slots once, using the
        // shape's index, rather than searching all declarations per key.
        let mut remapped = None;
        shape
            .fields()
            .iter()
            .enumerate()
            .map(move |(at, field)| match ty {
                RtType::Object(object) => {
                    if let Some((key, _, ty)) = object.fields.get(at)
                        && key.same(&field.key)
                    {
                        return ty.clone();
                    }
                    if !object.fields.is_empty() {
                        let listed = remapped.get_or_insert_with(|| {
                            let mut listed = vec![None; shape.fields().len()];
                            for (key, _, ty) in &object.fields {
                                if let Some(index) = shape.position(key) {
                                    listed[index] = Some(ty);
                                }
                            }
                            listed
                        });
                        if let Some(ty) = listed[at] {
                            return ty.clone();
                        }
                    }
                    object.rest_type(self, &field.key)
                }
                RtType::StringMap(item) if field.key.as_name().is_some() => (**item).clone(),
                _ => RtType::Any,
            })
    }

    /// The meaning of `named`, a use of a declared type: its declaration's
    /// meaning, given its types.
    pub fn payload(&self, named: &RtNamed) -> RtType {
        if !named.args.is_empty() && self.inspected_trait(named.def).is_some() {
            return Fitting::new(self).alias_payload(named);
        }
        self.declared_payload(named)
    }

    fn declared_payload(&self, named: &RtNamed) -> RtType {
        self.type_def(named.def)
            .target
            .substitute_in(&named.args, Some(self))
    }

    /// Whether every value of type `a` is a value of type `b`.
    pub fn type_fits(&self, a: &RtType, b: &RtType) -> bool {
        Fitting::new(self).fits(a, b)
    }

    /// A host or a test against an open type can supply a callable
    /// behind a broader type. Its shape alone doesn't prove the body can
    /// take the advertised arguments.
    pub(crate) fn callable_fits(
        &self,
        body: &crate::ir::Body,
        expected: &RtCallable,
        checked: bool,
    ) -> bool {
        let Some(shape) = body.shape() else {
            return false;
        };
        let mut fitting = Fitting::new(self);
        if (body.needs_instance() && !checked) || body.host_params().len() != shape.params.len() {
            // Never -> Any can only observe the shape, even for a body
            // whose generic parameter and result types were erased.
            return shape.fits(&expected.shape)
                && expected
                    .params
                    .iter()
                    .all(|p| fitting.fits(p, &RtType::Never))
                && fitting.fits(&RtType::Any, &expected.result);
        }
        // A checked handle retains a concrete signature which the
        // shared body lacks. A value parameter T instantiated with a
        // callback is escaping. Its state slots must still agree, and
        // every type the body does describe must still fit.
        let mut concrete = std::borrow::Cow::Borrowed(shape);
        if body.needs_instance() {
            for (i, (param, wanted)) in shape.params.iter().zip(&expected.shape.params).enumerate()
            {
                if wanted.escaping
                    && !param.call_only
                    && !param.escaping
                    && matches!(body.host_params()[i], RtType::Any)
                {
                    concrete.to_mut().params[i].escaping = true;
                }
            }
        }
        let fallback = if checked {
            &expected.result
        } else {
            &RtType::Any
        };
        fitting.callable(
            &concrete,
            body.host_params(),
            body.host_result().unwrap_or(fallback),
            expected,
        )
    }

    /// Whether two types have the same values.
    pub fn same_type(&self, a: &RtType, b: &RtType) -> bool {
        self.type_fits(a, b) && self.type_fits(b, a)
    }
}

impl RtObject {
    /// Only unlisted keys reach here. A key can match several rests,
    /// e.g. after a spread of two maps. As for a computed key read, keep
    /// all possible value types. A present optional field needs no `none`.
    fn rest_type(&self, program: &Program, key: &Key) -> RtType {
        let mut values = self.rests.iter().filter_map(|(constraint, ty)| {
            crate::eval::computed_fits(program, key.to_value(), constraint.clone()).then_some(ty)
        });
        let Some(first) = values.next() else {
            return RtType::Any;
        };
        let Some(second) = values.next() else {
            return first.clone();
        };
        // Merge only when necessary, dropping repeated members but
        // retaining written literals even beside their base type.
        let mut members: Vec<RtType> = Vec::new();
        for ty in [first, second].into_iter().chain(values) {
            let parts = match ty {
                RtType::Union(parts) => parts.as_ref(),
                ty => std::slice::from_ref(ty),
            };
            for part in parts {
                if !members.iter().any(|member| member.same(part)) {
                    members.push(part.clone());
                }
            }
        }
        RtType::union(members)
    }
}

/// A type within a single comparison or test. The type must stay alive
/// while its key is in use. Allocation addresses are only compared,
/// including across a suspension of a runtime test.
#[derive(Eq, Hash, PartialEq)]
enum TypeKey {
    Allocation(std::mem::Discriminant<RtType>, usize),
    Declared(u32, Box<[Self]>),
    Builtin(std::mem::Discriminant<RtType>),
    Int(crate::Int),
    Bool(bool),
    String(Arc<str>),
    Param(u32),
}

impl TypeKey {
    fn pair(a: &RtType, b: &RtType) -> Option<(Self, Self)> {
        if a.branch().is_none() && b.branch().is_none() {
            return None;
        }
        Some((Self::of(a)?, Self::of(b)?))
    }

    fn of(ty: &RtType) -> Option<Self> {
        // Substitution makes fresh uses of a declaration. Compare their
        // immediate arguments, keeping allocation identity below those,
        // so forming a key never expands the graph.
        if let RtType::Named(named) = ty {
            let args = named.args.iter().map(Self::argument).collect::<Option<_>>();
            if let Some(args) = args {
                return Some(Self::Declared(named.def, args));
            }
        }
        Self::argument(ty)
    }

    fn argument(ty: &RtType) -> Option<Self> {
        use RtType as T;
        let allocation = |address| Self::Allocation(std::mem::discriminant(ty), address);
        Some(match ty {
            T::Any
            | T::Never
            | T::Int
            | T::Float
            | T::Bool
            | T::String
            | T::None
            | T::Range
            | T::Bytes
            | T::AnyCallable => Self::Builtin(std::mem::discriminant(ty)),
            T::Literal(Value::Int(n)) => Self::Int(n.clone()),
            T::Literal(Value::Bool(b)) => Self::Bool(*b),
            T::Literal(Value::String(s)) => Self::String(s.clone()),
            T::Literal(_) => return None,
            T::List(item) | T::StringMap(item) | T::Type(item) | T::Exact(item) => {
                allocation(Arc::as_ptr(item).addr())
            }
            T::Implicit(member) => allocation(Arc::as_ptr(member).addr()),
            T::Named(named) => allocation(Arc::as_ptr(named).addr()),
            T::Tuple(items) | T::Union(items) => allocation(Arc::as_ptr(items).addr()),
            T::Object(object) => allocation(Arc::as_ptr(object).addr()),
            T::Callable(function) => allocation(Arc::as_ptr(function).addr()),
            T::Param(i) => Self::Param(*i),
        })
    }
}

/// One value's alternatives can reuse a failed test of the same alias.
/// Retain each use while its key can refer to its arguments.
#[derive(Default)]
pub(crate) struct TestedAliases {
    seen: HashMap<TypeKey, RtType>,
}

impl TestedAliases {
    pub(crate) fn repeated(&mut self, ty: &RtType) -> bool {
        let Some(key) = TypeKey::of(ty) else {
            return false;
        };
        if let std::collections::hash_map::Entry::Vacant(slot) = self.seen.entry(key) {
            slot.insert(ty.clone());
            return false;
        }
        true
    }
}

/// Whether a type can be unfolded without making a recursive assumption.
/// A substitution can only put the given arguments into the declaration's
/// target, so inspecting both graphs suffices. Keep all temporary inputs
/// alive while their allocation keys are in use.
#[derive(Default)]
struct Acyclic {
    known: HashMap<Branch, (RtType, bool)>,
}

impl Acyclic {
    fn check(&mut self, program: &Program, root: &RtType) -> bool {
        use RtType as T;
        enum Step<'a> {
            Visit(&'a RtType),
            Finish(Branch),
        }
        let mut pending = Vec::new();
        // A leaf or cached root needs no stack allocation.
        let mut first = Some(Step::Visit(root));
        while let Some(step) = first.take().or_else(|| pending.pop()) {
            match step {
                Step::Visit(ty) => {
                    if let Some(key) = ty.branch() {
                        // An unfinished branch is an ancestor. Finding it
                        // again means the entire active path reaches a
                        // cycle, so its provisional false answers stand.
                        if let Some((_, done)) = self.known.get(&key) {
                            if !done {
                                return false;
                            }
                            continue;
                        }
                        self.known.insert(key, (ty.clone(), false));
                        pending.push(Step::Finish(key));
                    }
                    match ty {
                        T::Named(named) => {
                            // A generic trait can introduce receivers
                            // outside the declaration's written graph.
                            if !named.args.is_empty()
                                && program.inspected_trait(named.def).is_some()
                            {
                                return false;
                            }
                            pending.extend(named.args.iter().map(Step::Visit));
                            pending.push(Step::Visit(&program.type_def(named.def).target));
                        }
                        T::List(ty) | T::StringMap(ty) | T::Type(ty) | T::Exact(ty) => {
                            pending.push(Step::Visit(ty))
                        }
                        T::Tuple(items) | T::Union(items) => {
                            pending.extend(items.iter().map(Step::Visit))
                        }
                        T::Object(row) => {
                            pending.extend(row.fields.iter().map(|(_, _, ty)| Step::Visit(ty)));
                            for (key, value) in &row.rests {
                                pending.extend([Step::Visit(key), Step::Visit(value)]);
                            }
                        }
                        T::Callable(f) => {
                            pending.extend(f.params.iter().map(Step::Visit));
                            pending.push(Step::Visit(&f.result));
                        }
                        T::Implicit(member) => pending.push(Step::Visit(&member.payload)),
                        T::Any
                        | T::Never
                        | T::Int
                        | T::Float
                        | T::Bool
                        | T::String
                        | T::None
                        | T::Range
                        | T::Bytes
                        | T::AnyCallable
                        | T::Param(_)
                        | T::Literal(_) => {}
                    }
                }
                Step::Finish(key) => self.known.get_mut(&key).expect("visited").1 = true,
            }
        }
        true
    }
}

/// Working out whether one type fits another.
struct Fitting<'p> {
    program: &'p Program,
    /// The pairs of types being compared, one of which is declared, that
    /// enclose the comparison under way. Each is taken to fit while it is
    /// being worked out, so that types that refer to themselves can be
    /// compared: they fit if nothing tells them apart.
    assumed: Vec<(RtType, RtType)>,
    /// Bound checks can return to the same impl with a newly
    /// constructed argument on every step, unlike ordinary aliases.
    active_impls: Vec<(&'p InspectedImpl, Vec<RtType>)>,
    acyclic: Option<Box<Acyclic>>,
    visits: usize,
    /// Results for this exact set of assumptions. Hold both types alive
    /// since temporarily instantiated payloads can supply the keys.
    complete: HashMap<(TypeKey, TypeKey), (RtType, RtType, bool)>,
}

impl<'p> Fitting<'p> {
    fn new(program: &'p Program) -> Self {
        Self {
            program,
            assumed: Vec::new(),
            active_impls: Vec::new(),
            acyclic: None,
            visits: 0,
            complete: HashMap::new(),
        }
    }

    fn fits(&mut self, a: &RtType, b: &RtType) -> bool {
        self.visits += 1;
        let mut key = None;
        if self.visits > 32 {
            let Some(pair) = TypeKey::pair(a, b) else {
                return self.compare(a, b);
            };
            if let Some((_, _, result)) = self.complete.get(&pair) {
                return *result;
            }
            key = Some(pair);
        }
        let result = self.compare(a, b);
        // A long first path can cross the threshold before we return.
        // Keep its answers too, ready for the next path to the same node.
        if self.visits > 32
            && let Some(pair) = key.or_else(|| TypeKey::pair(a, b))
        {
            self.complete.insert(pair, (a.clone(), b.clone(), result));
        }
        result
    }

    fn compare(&mut self, a: &RtType, b: &RtType) -> bool {
        use RtType as T;
        match (a, b) {
            (_, T::Any) | (T::Never, _) => return true,
            _ => {}
        }
        if a.same(b) {
            return true;
        }
        // A declared type is compared by unfolding it, which could go on
        // without end if it refers to itself. Either side may be the one
        // unfolded, so the pair is assumed when either is declared. It is
        // assumed only until it has been worked out: one that failed must
        // not hold for the comparisons after it.
        if !matches!(a, T::Named(_)) && !matches!(b, T::Named(_)) {
            return self.unfold(a, b);
        }
        // Keep the current cache when neither type can recurse.
        if self.visits > 32 {
            let plain = self.acyclic.get_or_insert_default();
            if plain.check(self.program, a) && plain.check(self.program, b) {
                return self.unfold(a, b);
            }
        }
        if self
            .assumed
            .iter()
            .any(|(mine, theirs)| mine.same(a) && theirs.same(b))
        {
            return true;
        }
        self.assumed.push((a.clone(), b.clone()));
        // A recursive comparison can succeed here on an assumption
        // that fails later. Its results must not escape this scope.
        let outer = std::mem::take(&mut self.complete);
        let fits = self.unfold(a, b);
        self.complete = outer;
        self.assumed.pop();
        fits
    }

    fn callable(
        &mut self,
        shape: &CallShape,
        params: &[RtType],
        result: &RtType,
        expected: &RtCallable,
    ) -> bool {
        shape.fits(&expected.shape)
            && params
                .iter()
                .zip(&expected.params)
                .zip(shape.params.iter().zip(&expected.shape.params))
                .all(|((a, b), (given, wanted))| {
                    (given.call_only == wanted.call_only || self.fits(b, &RtType::Never))
                        && self.fits(b, a)
                })
            && self.fits(result, &expected.result)
    }

    /// Whether `a` fits `b`, taking any declared type on either side as
    /// what it means.
    fn unfold(&mut self, a: &RtType, b: &RtType) -> bool {
        use RtType as T;
        if let (T::Named(mine), T::Named(theirs)) = (a, b)
            && mine.def == theirs.def
            && !mine.args.is_empty()
            && let Some(info) = self.program.inspected_trait(mine.def)
            && self.arguments_fit(&mine.args, &theirs.args, &info.variance)
        {
            return true;
        }
        let alias = |ty: &RtType| match ty {
            T::Named(named) => matches!(self.program.type_def(named.def).kind, TypeDefKind::Alias),
            _ => false,
        };
        if alias(a) {
            let T::Named(named) = a else {
                unreachable!("checked above")
            };
            let payload = self.alias_payload(named);
            return self.fits(&payload, b);
        }
        if alias(b) {
            let T::Named(named) = b else {
                unreachable!("checked above")
            };
            let payload = self.alias_payload(named);
            return self.fits(a, &payload);
        }
        match (a, b) {
            (T::Union(members), _) => members.iter().all(|member| self.fits(member, b)),
            (_, T::Union(members)) => members.iter().any(|member| self.fits(a, member)),
            (T::Named(mine), T::Named(theirs)) if mine.def == theirs.def => mine
                .args
                .iter()
                .zip(&theirs.args)
                .all(|(mine, theirs)| self.fits(mine, theirs)),
            // A member fits its enum.
            (T::Named(mine), T::Named(theirs))
                if matches!(self.program.type_def(mine.def).kind,
                    TypeDefKind::Member { family, .. } if family == theirs.def) =>
            {
                true
            }
            (T::Implicit(mine), T::Named(theirs)) if mine.family == theirs.def => true,
            (T::Implicit(mine), T::Implicit(theirs)) if mine.mark == theirs.mark => {
                self.fits(&mine.payload, &theirs.payload)
            }
            (T::Named(named), _) => {
                let payload = self.program.payload(named);
                self.fits(&payload, b)
            }
            (T::Implicit(member), _) => self.fits(&member.payload, b),
            (_, T::Named(_) | T::Implicit(_)) => false,
            (T::Exact(mine), T::Exact(theirs)) => {
                self.fits(mine, theirs) && self.fits(theirs, mine)
            }
            (T::Exact(mine) | T::Type(mine), T::Type(theirs)) => self.fits(mine, theirs),
            (T::Literal(literal), T::Literal(other)) => crate::eval::values_equal(literal, other),
            (T::Literal(literal), base) => matches!(
                (literal, base),
                (Value::Int(_), T::Int) | (Value::String(_), T::String) | (Value::Bool(_), T::Bool)
            ),
            (T::List(mine), T::List(theirs)) => self.fits(mine, theirs),
            (T::Tuple(mine), T::Tuple(theirs)) => {
                mine.len() == theirs.len()
                    && mine
                        .iter()
                        .zip(theirs.iter())
                        .all(|(mine, theirs)| self.fits(mine, theirs))
            }
            (T::Tuple(items), T::List(element)) => {
                items.iter().all(|item| self.fits(item, element))
            }
            (T::Object(mine), T::StringMap(value)) => {
                mine.fields
                    .iter()
                    .all(|(key, _, ty)| key.as_name().is_some() && self.fits(ty, value))
                    && mine
                        .rests
                        .iter()
                        .all(|(key, ty)| self.fits(key, &T::String) && self.fits(ty, value))
            }
            (T::StringMap(mine), T::StringMap(theirs)) => self.fits(mine, theirs),
            (T::Object(mine), T::Object(theirs)) => {
                let listed = theirs.fields.iter().all(|(key, _, theirs)| {
                    mine.fields
                        .iter()
                        .find(|(other, _, _)| other.same(key))
                        .is_some_and(|(_, _, mine)| self.fits(mine, theirs))
                });
                listed
                    && theirs.rests.iter().all(|(key, value)| {
                        mine.fields.iter().all(|(field, _, ty)| {
                            theirs
                                .fields
                                .iter()
                                .any(|(listed, _, _)| listed.same(field))
                                || !self.fits(&T::Literal(field.to_value()), key)
                                || self.fits(ty, value)
                        }) && mine
                            .rests
                            .iter()
                            .all(|(other, ty)| !self.overlap(other, key) || self.fits(ty, value))
                    })
            }
            (T::Callable(mine), T::Callable(theirs)) => {
                self.callable(&mine.shape, &mine.params, &mine.result, theirs)
            }
            (T::Callable(_), T::AnyCallable) => true,
            (T::Int, T::Int)
            | (T::Float, T::Float)
            | (T::Bool, T::Bool)
            | (T::String, T::String)
            | (T::None, T::None)
            | (T::Range, T::Range)
            | (T::Bytes, T::Bytes) => true,
            _ => false,
        }
    }

    /// Whether some key is of both types.
    fn overlap(&mut self, a: &RtType, b: &RtType) -> bool {
        self.fits(a, b) || self.fits(b, a)
    }
}

/// A type, as it is written.
impl fmt::Display for RtType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RtType::Any => f.write_str("Any"),
            RtType::Never => f.write_str("Never"),
            RtType::Int => f.write_str("Int"),
            RtType::Float => f.write_str("Float"),
            RtType::Bool => f.write_str("Bool"),
            RtType::String => f.write_str("String"),
            RtType::None => f.write_str("None"),
            RtType::Range => f.write_str("Range"),
            RtType::Bytes => f.write_str("Bytes"),
            RtType::Literal(value) => write!(f, "{value}"),
            RtType::List(element) => write!(f, "List<{element}>"),
            RtType::Tuple(items) => {
                f.write_str("[")?;
                for (index, item) in items.iter().enumerate() {
                    if index > 0 {
                        f.write_str(", ")?;
                    }
                    write!(f, "{item}")?;
                }
                f.write_str("]")
            }
            RtType::Object(object) if object.fields.is_empty() && object.rests.is_empty() => {
                f.write_str("{}")
            }
            RtType::Object(object) => {
                f.write_str("{ ")?;
                let mut first = true;
                for (_, written, ty) in &object.fields {
                    if !first {
                        f.write_str("; ")?;
                    }
                    first = false;
                    write!(f, "{written}: {ty}")?;
                }
                for (key, ty) in &object.rests {
                    if !first {
                        f.write_str("; ")?;
                    }
                    first = false;
                    write!(f, "[{key}]: {ty}")?;
                }
                f.write_str(" }")
            }
            RtType::Callable(callable) => fmt::Display::fmt(&callable.written, f),
            RtType::AnyCallable => f.write_str("Callable"),
            RtType::StringMap(value) => write!(f, "an object of string keys and {value} values"),
            RtType::Union(members) => {
                for (index, member) in members.iter().enumerate() {
                    if index > 0 {
                        f.write_str(" | ")?;
                    }
                    match member {
                        RtType::Callable(_) => write!(f, "({member})")?,
                        _ => write!(f, "{member}")?,
                    }
                }
                Ok(())
            }
            RtType::Named(named) => {
                f.write_str(&named.name)?;
                write_args(f, &named.args)
            }
            RtType::Implicit(member) => f.write_str(crate::value::local_type_name(&member.name)),
            RtType::Type(inner) if matches!(**inner, RtType::Any) => f.write_str("Type"),
            RtType::Type(inner) => write!(f, "Type<{inner}>"),
            RtType::Exact(inner) => write!(f, "typeof {inner}"),
            RtType::Param(index) => write!(f, "#{index}"),
        }
    }
}

fn write_args(f: &mut fmt::Formatter<'_>, args: &[RtType]) -> fmt::Result {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn shared(mut leaf: RtType, depth: usize) -> RtType {
        for _ in 0..depth {
            leaf = RtType::Tuple(Arc::new([leaf.clone(), leaf]));
        }
        leaf
    }

    #[test]
    fn substituting_a_callback_changes_only_the_value_parameters_shape() {
        use crate::ir::ParamShape;

        let callback = RtType::Callable(Arc::new(RtCallable {
            shape: Arc::new(CallShape {
                params: vec![],
                ordered: false,
            }),
            params: vec![],
            result: RtType::Int,
            written: "(): Int".into(),
        }));
        let value = ParamShape {
            default: false,
            rest: false,
            escaping: false,
            call_only: false,
        };
        let called = ParamShape {
            call_only: true,
            ..value
        };
        let original = Arc::new(CallShape {
            params: vec![value, called],
            ordered: false,
        });
        let template = RtType::Callable(Arc::new(RtCallable {
            shape: original.clone(),
            params: vec![RtType::Param(0), callback.clone()],
            result: RtType::Param(0),
            written: "(T, (): Int): T".into(),
        }));
        let RtType::Callable(concrete) = template.substitute(&[callback]) else {
            unreachable!()
        };
        assert_eq!(
            concrete.shape.params,
            [
                ParamShape {
                    escaping: true,
                    ..value
                },
                called
            ]
        );
        for ty in [template.substitute(&[RtType::Int]), template.retabled(&[])] {
            let RtType::Callable(f) = ty else {
                unreachable!()
            };
            assert!(Arc::ptr_eq(&f.shape, &original));
        }
    }

    #[test]
    fn fitting_different_shared_types_does_not_expand_every_path() {
        use crate::ir::{NodeKind, ProgramBuilder};
        use gcsl2_diagnostics::{SourceMap, Span, TextRange};

        let span = Span::new(SourceMap::new().add("test", ""), TextRange::default());
        let mut builder = ProgramBuilder::new();
        let root = builder.add(NodeKind::Unreachable, span);
        let program = builder.finish(root);
        let narrow = shared(RtType::Literal(Value::Bool(false)), 32);
        let wide = shared(RtType::Bool, 32);
        assert!(program.type_fits(&narrow, &wide));
        assert!(!program.type_fits(&wide, &narrow));
    }

    #[test]
    fn repeated_alias_arguments_can_fit_scalar_and_wrapped_types() {
        use crate::ir::{NodeKind, ProgramBuilder};
        use gcsl2_diagnostics::{SourceMap, Span, TextRange};

        let mut builder = ProgramBuilder::new();
        let def = builder.add_type_def(TypeDef {
            sealed: false,
            name: "Twice".into(),
            kind: TypeDefKind::Alias,
            target: RtType::Union(Arc::new([RtType::Param(0), RtType::Param(0)])),
        });
        let repeated = |mut ty| {
            for _ in 0..32 {
                ty = RtType::Named(Arc::new(RtNamed {
                    def,
                    name: "Twice".into(),
                    args: vec![ty],
                }));
            }
            ty
        };
        let span = Span::new(SourceMap::new().add("test", ""), TextRange::default());
        let root = builder.add(NodeKind::Unreachable, span);
        let program = builder.finish(root);
        let mut fit = Fitting::new(&program);
        let ints = repeated(RtType::Int);
        assert!(fit.fits(&ints, &RtType::Int));
        assert!(!fit.fits(&RtType::Bool, &ints));
        assert!(!fit.fits(&ints, &RtType::Float));
        let yes = RtType::Literal(Value::Bool(true));
        let no = RtType::Literal(Value::Bool(false));
        let booleans = repeated(yes.clone());
        assert!(fit.fits(&yes, &booleans));
        assert!(!fit.fits(&no, &booleans));
        let element = Arc::new(RtType::Int);
        let lists = repeated(RtType::List(element.clone()));
        assert!(fit.fits(&lists, &RtType::List(element.clone())));
        assert!(!fit.fits(&lists, &RtType::Type(element)));
        assert!(fit.visits < 1_000, "{} comparisons", fit.visits);
    }

    #[test]
    fn fitting_separate_uses_of_an_alias_reuses_only_the_same_arguments() {
        use crate::ir::{NodeKind, ProgramBuilder};
        use gcsl2_diagnostics::{SourceMap, Span, TextRange};

        let mut builder = ProgramBuilder::new();
        let applied = |def, arg| {
            RtType::Named(Arc::new(RtNamed {
                def,
                name: "Choice".into(),
                args: vec![arg],
            }))
        };
        let mut alias = |target| {
            builder.add_type_def(TypeDef {
                sealed: false,
                name: "Choice".into(),
                kind: TypeDefKind::Alias,
                target,
            })
        };
        let mut left = alias(RtType::Param(0));
        let mut right = alias(RtType::Int);
        let pair = |a, b| {
            RtType::Union(Arc::new([
                applied(a, RtType::Param(0)),
                applied(b, RtType::Param(0)),
            ]))
        };
        for _ in 0..24 {
            (left, right) = (alias(pair(left, right)), alias(pair(right, left)));
        }
        let span = Span::new(SourceMap::new().add("test", ""), TextRange::default());
        let root = builder.add(NodeKind::Unreachable, span);
        let program = builder.finish(root);
        let ints = applied(left, RtType::Int);
        let mixed = applied(left, RtType::String);
        let mut fit = Fitting::new(&program);
        assert!(fit.fits(&ints, &RtType::Int));
        assert!(!fit.fits(&RtType::Bool, &mixed));
        assert!(!fit.fits(&mixed, &RtType::Int));
        assert!(fit.fits(&RtType::String, &mixed));
        assert!(fit.fits(&ints, &mixed));
        assert!(!fit.fits(&mixed, &ints));
        assert!(fit.visits < 10_000, "{} comparisons", fit.visits);
    }

    #[test]
    fn cached_fits_cannot_outlive_a_recursive_assumption() {
        use crate::ir::{NodeKind, ProgramBuilder};
        use gcsl2_diagnostics::{SourceMap, Span, TextRange};

        let mut builder = ProgramBuilder::new();
        let mut recursive = |name: &str, leaf| {
            let name: Arc<str> = name.into();
            let def = builder.add_type_def(TypeDef {
                sealed: false,
                name: name.clone(),
                kind: TypeDefKind::Alias,
                target: RtType::Any,
            });
            let named = RtType::Named(Arc::new(RtNamed {
                def,
                name,
                args: vec![],
            }));
            let link = RtType::Tuple(Arc::new([named.clone()]));
            builder.set_type_def(def, RtType::Tuple(Arc::new([link.clone(), leaf])));
            (named, link)
        };
        let (a, link_a) = recursive("A", RtType::Int);
        let (b, link_b) = recursive("B", RtType::Bool);
        let span = Span::new(SourceMap::new().add("test", ""), TextRange::default());
        let root = builder.add(NodeKind::Unreachable, span);
        let program = builder.finish(root);
        let mut fitting = Fitting::new(&program);
        fitting.visits = 32;
        // The link comparison succeeds under the assumption A fits B.
        // The mismatched leaf invalidates that assumption.
        assert!(!fitting.fits(&a, &b));
        assert!(!fitting.fits(&link_a, &link_b));
    }

    #[test]
    fn rewriting_and_comparing_shared_types_follows_the_graph() {
        let kind = |def, arg| {
            RtType::Named(Arc::new(RtNamed {
                def,
                name: "Box".into(),
                args: vec![arg],
            }))
        };
        let template = shared(kind(0, RtType::Param(0)), 12);
        let copy = template.retabled(&[7]).substitute(&[RtType::Int]);
        assert!(copy.same(&shared(kind(7, RtType::Int), 12)));
        let RtType::Tuple(top) = &copy else {
            unreachable!()
        };
        let [RtType::Tuple(left), RtType::Tuple(right)] = top.as_ref() else {
            unreachable!()
        };
        assert!(Arc::ptr_eq(left, right));
        let instantiated = shared(copy, 22);
        let expected = shared(kind(7, RtType::Int), 34);
        assert!(instantiated.same(&expected));
        assert!(!instantiated.same(&shared(kind(0, RtType::Int), 34)));
        let other = shared(kind(7, RtType::Bool), 34);
        let left = RtType::Tuple(Arc::new([instantiated.clone(), instantiated]));
        let right = RtType::Tuple(Arc::new([expected, other]));
        assert!(!left.same(&right));
    }
}
