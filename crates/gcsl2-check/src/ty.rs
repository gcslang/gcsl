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

use std::collections::HashSet;
use std::fmt;
use std::sync::Arc;

use gcsl2_runtime::ir::{CallShape, NumKind, ParamShape, TypeTest};
use gcsl2_runtime::{FieldName, Int, Shape, Value};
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

/// The type of an object: its fields' names and types, in order.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ObjectTy {
    fields: Vec<(Arc<str>, Ty)>,
}

impl ObjectTy {
    /// The type of objects with `fields`, in order.
    pub fn new(fields: Vec<(Arc<str>, Ty)>) -> Self {
        Self { fields }
    }

    /// The fields' names and types, in order.
    pub fn fields(&self) -> &[(Arc<str>, Ty)] {
        &self.fields
    }

    /// The index and type of the field named `name`.
    pub fn field(&self, name: &str) -> Option<(usize, &Ty)> {
        self.fields
            .iter()
            .enumerate()
            .find_map(|(index, (field, ty))| (&**field == name).then_some((index, ty)))
    }

    /// The runtime shape of objects of this type.
    pub fn shape(&self) -> Shape {
        Shape::new(
            self.fields
                .iter()
                .map(|(field, _)| field_name(field))
                .collect::<Vec<_>>(),
        )
    }
}

/// A field's name, as the runtime knows it.
pub(crate) fn field_name(name: &Arc<str>) -> FieldName {
    FieldName {
        name: name.clone(),
        written: name::display(name).into(),
    }
}

/// The type of a callable: its parameters, its result, and whether it is
/// pure.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct FnTy {
    /// The parameters, in order.
    pub params: Vec<ParamTy>,
    /// The result's type.
    pub result: Ty,
    /// Whether it is pure: it has no effects.
    pub pure: bool,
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
    /// Whether it has a default, and so can only be passed by name.
    pub default: bool,
    /// Whether it is `...rest`, which takes the arguments left.
    pub rest: bool,
    /// Whether it is a callable that can be stored, rather than only
    /// called.
    pub escaping: bool,
}

impl ParamTy {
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

impl FnTy {
    /// Whether a callable of this type can be used where one of type
    /// `other` is expected. Parameters fit the other way round: every
    /// argument the other takes must fit this one's parameter. This one
    /// may have more parameters, if they have defaults.
    pub(crate) fn fits(&self, other: &FnTy) -> bool {
        if !self.pure && other.pure {
            return false;
        }
        if self.params.len() < other.params.len() {
            return false;
        }
        let params_fit =
            self.params
                .iter()
                .enumerate()
                .all(|(index, mine)| match other.params.get(index) {
                    Some(theirs) => {
                        mine.rest == theirs.rest
                            && mine.escaping == theirs.escaping
                            && (theirs.name.is_none() || theirs.name == mine.name)
                            && (!theirs.default || mine.default)
                            && theirs.ty.fits(&mine.ty)
                    }
                    // An extra parameter must have a default, and must not
                    // take a state that a call through the other type
                    // would not give.
                    None => {
                        mine.default
                            && !(matches!(mine.ty, Ty::Function(_)) && !mine.escaping && !mine.rest)
                    }
                });
        params_fit && self.result.fits(&other.result)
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
            pure: self.pure,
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
    let (Ty::Function(value), Ty::Function(expected)) = (value, expected) else {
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
    match ty {
        Ty::Lambda(_) => true,
        Ty::Union(members) | Ty::Tuple(members) => members.iter().any(has_lambda),
        Ty::List(element) => has_lambda(element),
        Ty::Object(object) => object.fields().iter().any(|(_, field)| has_lambda(field)),
        _ => false,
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
        let mut kept: Vec<(usize, Ty)> = Vec::with_capacity(others.len() + literals.len());
        for (position, (index, member)) in others.iter().enumerate() {
            // Drop a member that fits inside another, keeping the first of
            // two equal ones.
            let absorbed = others
                .iter()
                .enumerate()
                .any(|(other_position, (_, other))| {
                    other_position != position
                        && member.fits_strictly(other)
                        && (!other.fits_strictly(member) || other_position < position)
                });
            if !absorbed {
                kept.push((*index, member.clone()));
            }
        }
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
    /// has none.
    pub fn members(&self) -> &[Ty] {
        match self {
            Ty::Union(members) => members,
            Ty::Never => &[],
            other => std::slice::from_ref(other),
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

    fn fits_in(&self, other: &Ty, strict: bool, convert: bool) -> bool {
        let fits = |a: &Ty, b: &Ty| a.fits_in(b, strict, convert);
        match (self, other) {
            (Ty::Error, _) | (_, Ty::Error) | (Ty::Never, _) => true,
            // Its parameters' types are known only at each call, so it can
            // be held only as itself: see `Ty::Lambda`.
            (Ty::Lambda(_), _) => self == other,
            (_, Ty::Any) => true,
            (Ty::Union(members), _) => members.iter().all(|member| fits(member, other)),
            (_, Ty::Union(members)) => members.iter().any(|member| fits(self, member)),
            (Ty::Literal(literal), _) if literal.base() == *other => true,
            (Ty::Int | Ty::Literal(Literal::Int(_)), Ty::Float) => convert,
            (Ty::List(a), Ty::List(b)) => fits(a, b),
            (Ty::Tuple(a), Ty::Tuple(b)) => {
                a.len() == b.len() && a.iter().zip(b.iter()).all(|(a, b)| fits(a, b))
            }
            (Ty::Tuple(a), Ty::List(b)) => a.iter().all(|item| fits(item, b)),
            (Ty::Object(a), Ty::Object(b)) => {
                (!strict || a.fields.len() == b.fields.len())
                    && b.fields
                        .iter()
                        .all(|(name, b_ty)| a.field(name).is_some_and(|(_, a_ty)| fits(a_ty, b_ty)))
            }
            (Ty::Function(a), Ty::Function(b)) => a.fits(b),
            _ => self == other,
        }
    }

    /// The type with its literal types widened to their bases, as a value
    /// that is meant to change has: `1` becomes `Int`, `{ kind: "git" }`
    /// becomes `{ kind: String }`, and a tuple becomes a list.
    pub fn widen(&self) -> Ty {
        match self {
            Ty::Literal(literal) => literal.base(),
            Ty::List(element) => Ty::List(Arc::new(element.widen())),
            Ty::Tuple(items) => Ty::List(Arc::new(Ty::union(items.iter().map(Ty::widen)))),
            Ty::Object(object) => Ty::Object(Arc::new(ObjectTy::new(
                object
                    .fields
                    .iter()
                    .map(|(name, ty)| (name.clone(), ty.widen()))
                    .collect(),
            ))),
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
        match self {
            Ty::List(element) => Some((**element).clone()),
            Ty::Tuple(items) => Some(Ty::union(items.iter().cloned())),
            _ => None,
        }
    }

    /// The type as a list type, if every value of it is a list: its
    /// element type is the union of the members' items. A tuple's literal
    /// types are kept.
    pub fn as_list(&self) -> Option<Ty> {
        let elements: Option<Vec<Ty>> = self.members().iter().map(Ty::element).collect();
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
        match self {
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
                Some(Arc::new(ObjectTy::new(fields)))
            }
            _ => None,
        }
    }

    /// Whether every value of this type is an object.
    pub fn is_object(&self) -> bool {
        !self.members().is_empty()
            && self
                .members()
                .iter()
                .all(|member| matches!(member, Ty::Object(_)))
    }

    /// The type of field `name` of a value of this type, if every value of
    /// it is an object with that field: the union of the members' types
    /// for it.
    pub fn field(&self, name: &str) -> Option<Ty> {
        if !self.is_object() {
            return None;
        }
        let types: Option<Vec<Ty>> = self
            .members()
            .iter()
            .map(|member| match member {
                Ty::Object(object) => object.field(name).map(|(_, ty)| ty.clone()),
                _ => None,
            })
            .collect();
        Some(Ty::union(types?))
    }

    /// The values of this type that are also values of `pattern`.
    pub fn intersect(&self, pattern: &Ty) -> Ty {
        if matches!(self, Ty::Error) || matches!(pattern, Ty::Error) {
            return Ty::Error;
        }
        let mut kept = Vec::new();
        for member in self.members() {
            for part in pattern.members() {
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
        for member in self.members() {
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
        let kept = self.members().iter().filter_map(|member| {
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
        let numeric = |ty: &Ty| ty.widen().num_kind().is_some();
        self.widen().members().iter().any(|a| {
            other.widen().members().iter().any(|b| {
                (numeric(a) && numeric(b)) || a.fits(b) || b.fits(a) || lists_may_equal(a, b)
            })
        })
    }

    /// The kind of number every value of this type is, if they are all
    /// numbers of one kind.
    pub(crate) fn num_kind(&self) -> Option<NumKind> {
        match self.widen() {
            Ty::Int => Some(NumKind::Int),
            Ty::Float => Some(NumKind::Float),
            _ => None,
        }
    }

    /// Whether every value of this type is a string.
    pub(crate) fn is_string(&self) -> bool {
        self.widen() == Ty::String
    }

    /// Whether every value of this type is a boolean.
    pub(crate) fn is_bool(&self) -> bool {
        self.widen() == Ty::Bool
    }

    /// The runtime tests that tell whether a value is of this type, by its
    /// kind alone: it is if any test passes. `None` for `Any`, which every
    /// value passes.
    pub(crate) fn tests(&self) -> Option<Vec<TypeTest>> {
        let mut tests = Vec::new();
        for member in self.members() {
            tests.push(match member {
                Ty::Int => TypeTest::Int,
                Ty::Float => TypeTest::Float,
                Ty::Bool => TypeTest::Bool,
                Ty::String => TypeTest::String,
                Ty::None => TypeTest::None,
                Ty::Literal(literal) => TypeTest::Literal(literal.value()),
                Ty::List(_) | Ty::Tuple(_) => TypeTest::List,
                Ty::Range => TypeTest::Range,
                Ty::Object(_) => TypeTest::Object,
                Ty::Function(function) => TypeTest::Callable(Arc::new(function.shape())),
                Ty::Lambda(lambda) => TypeTest::Callable(lambda.shape.clone()),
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
        }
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
    match (member, part) {
        (Ty::Bool, Ty::Bool) => Ty::Bool,
        // An object with the fields the pattern names, narrowed to it.
        (Ty::Object(object), Ty::Object(pattern)) => {
            let mut fields = object.fields.clone();
            for (name, pattern_ty) in &pattern.fields {
                let Some(field) = fields.iter_mut().find(|(field, _)| field == name) else {
                    return Ty::Never;
                };
                let narrowed = field.1.intersect(pattern_ty);
                if narrowed == Ty::Never {
                    return Ty::Never;
                }
                field.1 = narrowed;
            }
            Ty::Object(Arc::new(ObjectTy::new(fields)))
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
            Ty::Object(Arc::new(ObjectTy::new(fields)))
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
            Ty::Range => f.write_str("Range"),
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
            Ty::Object(object) if object.fields.is_empty() => f.write_str("{}"),
            Ty::Object(object) => {
                f.write_str("{ ")?;
                for (index, (field, ty)) in object.fields.iter().enumerate() {
                    if index > 0 {
                        f.write_str("; ")?;
                    }
                    write!(f, "{}: {ty}", name::display(field))?;
                }
                f.write_str(" }")
            }
        }
    }
}

impl fmt::Display for FnTy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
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
        let marker = if self.pure { ":" } else { " ->" };
        write!(f, "{marker} {}", self.result)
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

    fn function(params: &[Ty], result: Ty, pure: bool) -> Ty {
        Ty::Function(Arc::new(FnTy {
            params: params.iter().cloned().map(ParamTy::positional).collect(),
            result,
            pure,
        }))
    }

    #[test]
    fn callables() {
        let pure = function(&[Ty::Int], Ty::Int, true);
        let effectful = function(&[Ty::Int], Ty::Int, false);
        assert!(pure.fits(&effectful));
        assert!(!effectful.fits(&pure));
        // Parameters fit the other way round.
        let takes_any_number = function(&[Ty::union([Ty::Int, Ty::Float])], int(1), true);
        assert!(takes_any_number.fits(&pure));
        assert!(!pure.fits(&takes_any_number));
        assert_eq!(pure.to_string(), "(Int): Int");
        assert_eq!(effectful.to_string(), "(Int) -> Int");
        assert_eq!(
            Ty::union([pure, Ty::None]).to_string(),
            "((Int): Int) | None"
        );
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
