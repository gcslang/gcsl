//! Values.

use std::fmt::{self, Write as _};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};

use crate::float::Float;
use crate::host::ExternValue;
use crate::int::Int;
use crate::ir::{BodyId, FragmentId, InputConversions};
use crate::key::Key;
use crate::lazy::{Lazy, dismantle};

pub(crate) mod contents;
mod joined;
mod list_index;

pub(crate) use joined::PreviousWindow;

/// A value a program computes.
#[derive(Clone, Debug)]
pub enum Value {
    /// An integer.
    Int(Int),
    /// A float.
    Float(Float),
    /// `true` or `false`.
    Bool(bool),
    /// Text: a sequence of Unicode code points.
    String(Arc<str>),
    /// `Bytes`: an immutable run of bytes.
    Bytes(Arc<[u8]>),
    /// `none`.
    None,
    /// A list.
    List(List),
    /// A range of integers.
    Range(Range),
    /// A range with a non-unit stride. See [`Value::range_parts`].
    SteppedRange(Arc<crate::SteppedRange>),
    /// An object.
    Object(Object),
    /// A callable: a function or a lambda, with the values it captured.
    Function(Function),
    /// A value of a distinct type or an enum's member: its payload, with a
    /// mark that says which type it is of. Everything but a test of its
    /// type, equality and its debug form sees the payload.
    Marked(Arc<Marked>),
    /// A type.
    Type(Arc<crate::types::RtType>),
    /// A value of an `extern type`: a host's data, with its type's mark.
    Extern(ExternValue),
}

macro_rules! from_scalar {
    ($from:ty, $variant:ident) => {
        impl From<$from> for Value {
            fn from(value: $from) -> Self {
                Self::$variant(value.into())
            }
        }
    };
}

from_scalar!(i64, Int);
from_scalar!(Int, Int);
from_scalar!(Float, Float);
from_scalar!(bool, Bool);
from_scalar!(&str, String);
from_scalar!(String, String);
from_scalar!(Arc<str>, String);

impl TryFrom<f64> for Value {
    type Error = &'static str;

    fn try_from(value: f64) -> Result<Self, Self::Error> {
        Float::new(value)
            .map(Self::Float)
            .ok_or("expected a finite float")
    }
}

/// A value of a distinct type or an enum's member.
///
/// A host cannot make one: a program makes it, or a host asks the
/// program to, with `Program::make`, which checks the declaration, its
/// seal and the payload. A host reads one with [`Marked::mark`] and
/// [`Marked::value`]. Its parts cannot be written:
///
/// ```compile_fail
/// # fn forge(marked: &gcsl2_runtime::Marked) -> gcsl2_runtime::Marked {
/// gcsl2_runtime::Marked {
///     mark: marked.mark().clone(),
///     value: gcsl2_runtime::Value::Int(0.into()),
///     thrown: None,
/// }
/// # }
/// ```
#[derive(Clone, Debug)]
pub struct Marked {
    /// Which type it is of.
    pub(crate) mark: Mark,
    /// Its payload, which may be marked itself, for a distinct type of a
    /// distinct type.
    pub(crate) value: Value,
    /// For an error that was thrown and caught, the failure it was thrown
    /// as, whose trace throwing it again keeps. Equality and the debug
    /// form ignore it.
    pub(crate) thrown: Option<Arc<crate::EvalError>>,
    /// For a value of a type that says what it is compared by, what its
    /// `equalBy()` gave, once a key held it: a key is encoded by that, so
    /// that two keys are the same when `==` says they are. Equality and
    /// the debug form ignore it.
    pub(crate) projection: OnceLock<Value>,
}

impl Marked {
    /// A marked value, made by the crates of GCSL that check what they
    /// make. Not for hosts: use `Program::make`.
    #[doc(hidden)]
    pub fn new_checked_elsewhere(mark: Mark, value: Value) -> Self {
        Self::new(mark, value, None)
    }

    /// A value of the type `mark` says, with payload `value`, thrown as
    /// `thrown` if it was.
    pub(crate) fn new(mark: Mark, value: Value, thrown: Option<Arc<crate::EvalError>>) -> Self {
        Self {
            mark,
            value,
            thrown,
            projection: OnceLock::new(),
        }
    }

    /// Which type it is of.
    pub fn mark(&self) -> &Mark {
        &self.mark
    }

    /// Its payload, which may be marked itself, for a distinct type of a
    /// distinct type.
    pub fn value(&self) -> &Value {
        &self.value
    }

    /// Whether it is an error that was thrown and caught, which keeps the
    /// failure it was thrown as.
    pub fn was_thrown(&self) -> bool {
        self.thrown.is_some()
    }
}

/// The mark of a distinct type or an enum's member, with its name.
///
/// A host reads one, with [`Mark::id`] and [`Mark::shown`], and cannot
/// make one.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Mark {
    /// Which type it is.
    pub(crate) id: MarkId,
    /// The type's name, including the name of its module when known.
    pub(crate) shown: Arc<str>,
}

impl Mark {
    /// A mark, made by the crates of GCSL that know the declaration it
    /// stands for. Not for hosts.
    #[doc(hidden)]
    pub fn new_checked_elsewhere(id: MarkId, shown: Arc<str>) -> Self {
        Self { id, shown }
    }

    /// Which type it is.
    pub fn id(&self) -> &MarkId {
        &self.id
    }

    /// The type's name, including the name of its module when known.
    pub fn shown(&self) -> &Arc<str> {
        &self.shown
    }

    /// The type's name as the value's debug form shows it.
    pub fn display_name(&self) -> &str {
        local_type_name(&self.shown)
    }
}

/// Separates the optional module prefix from the name within it.
pub(crate) fn local_type_name(name: &str) -> &str {
    match name.split_once(':') {
        Some((_, name)) if !name.starts_with(':') => name,
        _ => name,
    }
}

/// Which type a mark is of.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum MarkId {
    /// A distinct type, by its declaration's number.
    Distinct(u64),
    /// A member of an enum: the enum, by its declaration's number, and the
    /// member's name. A member created by constructing it has no
    /// declaration, so members are known by their names.
    Member {
        /// The enum.
        family: u64,
        /// The member's name.
        name: Arc<str>,
    },
}

impl Value {
    /// Makes a list of values supplied by a host.
    pub fn list(items: impl IntoIterator<Item = Value>) -> Self {
        Self::List(List::new(
            items.into_iter().map(Lazy::done).collect::<Vec<_>>(),
        ))
    }

    /// Makes an object. If a key is repeated, its last value wins and the
    /// field retains its first position and key (even for `1` and `1.0`).
    pub fn object<K: Into<Key>>(fields: impl IntoIterator<Item = (K, Value)>) -> Self {
        let mut made = Gathered::default();
        for (key, value) in fields {
            let key = key.into();
            let value = Lazy::done(value);
            if let Some(index) = made.position(&key) {
                made.values[index] = value;
            } else {
                made.append(FieldName::keyed(key), value);
            }
        }
        Self::Object(made.finish())
    }

    /// Whether a raw value can cross from a host into a graph. Executable
    /// values and lazy parts travel as graph-owned handles instead.
    pub fn is_host_value(&self, extern_type: impl Fn(&ExternValue) -> bool) -> bool {
        self.check_host_parts(extern_type, |_| {})
    }

    /// Record the marks for checking against a program once the whole
    /// value is known to contain only computed, portable data.
    pub(crate) fn check_host_parts<'a>(
        &'a self,
        extern_type: impl Fn(&ExternValue) -> bool,
        mut mark: impl FnMut(&'a Marked),
    ) -> bool {
        self.all_computed_parts(extern_type, |value| match value {
            Self::Function(_) | Self::Type(_) => false,
            // Definitions are hidden from field iteration, but still
            // hold callables of the graph that made the object.
            Self::Object(object) => object.definitions().is_empty(),
            Self::Marked(marked) if marked.thrown.is_some() => false,
            Self::Marked(marked) => {
                mark(marked);
                true
            }
            _ => true,
        })
    }

    /// Identifies a shared container while walking a value that keeps
    /// it alive. Scalars have no children to visit more than once.
    pub(crate) fn container_address(&self) -> Option<usize> {
        match self {
            Self::List(list) => Some(Arc::as_ptr(&list.0).addr()),
            Self::Object(object) => Some(Arc::as_ptr(&object.0).addr()),
            Self::Marked(marked) => Some(Arc::as_ptr(marked).addr()),
            _ => None,
        }
    }

    /// A complete value includes an object's keys and a list's rest.
    /// Keep shared containers alive through `self` so their addresses
    /// identify them for this walk. Small values need no visited set.
    pub(crate) fn all_computed_parts<'a>(
        &'a self,
        extern_type: impl Fn(&ExternValue) -> bool,
        mut accepts: impl FnMut(&'a Value) -> bool,
    ) -> bool {
        let mut first = Some(self);
        let mut pending = Vec::new();
        let mut remaining = 16;
        let mut seen = None;
        while let Some(value) = first.take().or_else(|| pending.pop()) {
            if let Some(key) = value.container_address() {
                if remaining > 0 {
                    remaining -= 1;
                } else if !seen
                    .get_or_insert_with(std::collections::HashSet::new)
                    .insert(key)
                {
                    continue;
                }
            }
            if !accepts(value) {
                return false;
            }
            let (parts, rest) = match value {
                Self::Extern(host) if !extern_type(host) => return false,
                Self::Marked(marked) => {
                    pending.extend(marked.projection.get());
                    pending.push(&marked.value);
                    continue;
                }
                Self::Object(object) => {
                    for field in object.shape().fields() {
                        match &field.key {
                            Key::Extern(host) if !extern_type(host) => return false,
                            Key::Value { value, .. } => pending.push(value),
                            _ => {}
                        }
                    }
                    (object.fields(), None)
                }
                Self::List(list) => (list.known(), list.rest()),
                _ => continue,
            };
            for part in parts.iter().chain(rest) {
                let Some(part) = part.computed() else {
                    return false;
                };
                pending.push(part);
            }
        }
        true
    }

    /// The lazy parts held by this value, without computing them.
    pub(crate) fn parts(&self) -> Vec<Lazy> {
        match self {
            Self::Object(object) => object.fields().to_vec(),
            Self::List(list) => list.parts().cloned().collect(),
            Self::Function(function) => {
                let mut parts = function.outer().to_vec();
                parts.extend(function.this().cloned());
                parts
            }
            Self::Marked(marked) => marked.value.parts(),
            _ => Vec::new(),
        }
    }

    /// The value with its marks taken off: what an operation on it sees.
    pub fn plain(self) -> Value {
        let mut value = self;
        while let Value::Marked(marked) = value {
            value = match Arc::try_unwrap(marked) {
                Ok(marked) => marked.value,
                Err(shared) => shared.value.clone(),
            };
        }
        value
    }

    /// The value under its marks.
    pub fn plain_ref(&self) -> &Value {
        let mut value = self;
        while let Value::Marked(marked) = value {
            value = &marked.value;
        }
        value
    }

    /// The marks the value carries, outermost first. A value of an `extern
    /// type` carries its type's last: it is a mark with nothing under it.
    pub fn marks(&self) -> impl Iterator<Item = &Mark> {
        let mut value = Some(self);
        std::iter::from_fn(move || match value? {
            Value::Marked(marked) => {
                value = Some(&marked.value);
                Some(&marked.mark)
            }
            Value::Extern(host) => {
                value = None;
                Some(host.mark())
            }
            _ => None,
        })
    }
}

/// A callable value: the body of code it runs, and the values of the
/// bindings around it that the body reads, captured when it was made.
///
/// A function defined in an object is bound to an object when it is read
/// from one, and reads that object's fields.
#[derive(Clone, Debug)]
pub struct Function(Arc<FunctionData>);

#[derive(Clone, Debug)]
struct FunctionData {
    inputs: Option<InputConversions>,
    /// Its name, as diagnostics and its debug form show it.
    name: Arc<str>,
    /// The fragment of the program its body is in.
    fragment: FragmentId,
    body: BodyId,
    /// The values its body reads from around it, as the body's outer
    /// captures list them.
    outer: Box<[Lazy]>,
    /// The object it is bound to, if it is a function in an object that
    /// was read from one.
    this: Option<Lazy>,
    /// Whether it is a function in an object, which reads that object's
    /// fields, and which a read through an object binds: not one kept to
    /// its own ([`Function::kept_own`]).
    method: bool,
}

impl Drop for FunctionData {
    fn drop(&mut self) {
        let mut parts = std::mem::take(&mut self.outer).into_vec();
        parts.extend(self.this.take());
        dismantle(parts);
    }
}

impl Function {
    pub(crate) fn new(
        name: Arc<str>,
        (fragment, body): (FragmentId, BodyId),
        outer: Box<[Lazy]>,
        this: Option<Lazy>,
        method: bool,
    ) -> Self {
        Self(Arc::new(FunctionData {
            inputs: None,
            name,
            fragment,
            body,
            outer,
            this,
            method,
        }))
    }

    /// The same function, bound to `object`, if it is a function in an
    /// object that is not bound yet: one read from an object stays bound
    /// to it.
    pub(crate) fn bind(&self, object: &Lazy) -> Option<Self> {
        if !self.0.method || self.0.this.is_some() {
            return None;
        }
        let mut bound = self.0.as_ref().clone();
        bound.this = Some(object.clone());
        Some(Self(Arc::new(bound)))
    }

    /// The same function, which no read through an object binds: called
    /// on no object, a function in an object reads its own fields, as its
    /// body's default for the object it is called on gives them. One bound
    /// already stays bound.
    pub(crate) fn kept_own(&self) -> Self {
        if !self.0.method {
            return self.clone();
        }
        let mut own = self.0.as_ref().clone();
        own.method = false;
        Self(Arc::new(own))
    }

    /// The same function, running `body`, a body of its fragment, instead:
    /// one of the instances of a lambda checked at each call, which read
    /// the same values.
    pub(crate) fn with_body(&self, body: BodyId) -> Self {
        let mut instance = self.0.as_ref().clone();
        instance.body = body;
        Self(Arc::new(instance))
    }

    /// Only the first change of signature knows what the original
    /// instance takes. Even an instance taking Any must remember that a
    /// later view of it taking Float does not make it convert integers.
    pub(crate) fn with_inputs(mut self, inputs: &InputConversions) -> Self {
        if self.0.inputs.is_none() {
            Arc::make_mut(&mut self.0).inputs = Some(inputs.clone());
        }
        self
    }

    pub(crate) fn inputs(&self) -> Option<&InputConversions> {
        self.0.inputs.as_ref()
    }

    /// Its name.
    pub fn name(&self) -> &str {
        &self.0.name
    }

    /// Its body, and the fragment the body is in.
    pub fn body(&self) -> (FragmentId, BodyId) {
        (self.0.fragment, self.0.body)
    }

    /// A definition of a kind has its kinded key, such as `test@boots`.
    /// Other definitions are named by the function alone.
    pub fn definition_name(&self) -> (&str, &str) {
        self.name().split_once('@').unwrap_or(("fn", self.name()))
    }

    pub(crate) fn outer(&self) -> &[Lazy] {
        &self.0.outer
    }

    /// The object it is bound to, if any.
    pub(crate) fn this(&self) -> Option<&Lazy> {
        self.0.this.as_ref()
    }

    /// Whether two callables are the same: the same code, with the same
    /// captured values.
    pub(crate) fn same(&self, other: &Function) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
            || (self.body() == other.body()
                && self.0.outer.len() == other.0.outer.len()
                && self
                    .0
                    .outer
                    .iter()
                    .zip(other.0.outer.iter())
                    .all(|(a, b)| a.same(b))
                && match (&self.0.this, &other.0.this) {
                    (None, None) => true,
                    (Some(a), Some(b)) => a.same(b),
                    _ => false,
                })
    }
}

/// A field's key, and how it is written.
#[derive(Clone, Debug)]
pub struct FieldName {
    /// The key: a name, or any other value that can be compared.
    pub key: Key,
    /// The key as it is written in source: a name, in backticks if it
    /// must be, or another key in brackets, as in `[80]`.
    pub written: Arc<str>,
}

impl FieldName {
    /// The field named `name`, written as `written`.
    pub fn named(name: Arc<str>, written: Arc<str>) -> Self {
        Self {
            key: Key::Name(name),
            written,
        }
    }

    /// The field whose key is `key`.
    pub fn keyed(key: Key) -> Self {
        let written = key.written();
        Self { key, written }
    }
}

/// The keys of an object's fields, in order. Objects of one type share one
/// shape.
#[derive(Debug, Default)]
pub struct Shape {
    fields: Box<[FieldName]>,
    /// For a shape of more than [`SEARCHED`] fields, where each key is,
    /// made the first time a key is looked for. Boxed, as the next, so that
    /// a shape that never needs them, which is most, stays small.
    index: OnceLock<Box<KeyIndex>>,
    /// A few key filters found to keep every key it has, so that a view of
    /// an object of it through one is the object itself: an object a
    /// method is called on many times is looked through once.
    whole_for: OnceLock<Box<std::sync::Mutex<Vec<Arc<crate::key::KeyFilter>>>>>,
}

impl Clone for Shape {
    /// The same keys, with what was found about them found again.
    fn clone(&self) -> Self {
        Self::new(self.fields.clone())
    }
}

/// The most fields a shape, or an object being made, finds a key among by
/// comparing it with each: one with more keeps an index.
pub const SEARCHED: usize = 16;

/// Where each of a run of fields' keys is, by the key's hash.
#[derive(Clone, Debug, Default)]
pub(crate) struct KeyIndex(std::collections::HashMap<u64, Vec<usize>>);

impl KeyIndex {
    /// An index of `fields`.
    fn of(fields: &[FieldName]) -> Self {
        let mut index = Self::default();
        for (position, field) in fields.iter().enumerate() {
            index.insert(&field.key, position);
        }
        index
    }

    /// Records that the field at `position` has key `key`.
    pub(crate) fn insert(&mut self, key: &Key, position: usize) {
        self.0.entry(key.hash_value()).or_default().push(position);
    }

    /// Where the field of `fields` whose key is `key` is.
    pub(crate) fn find(&self, fields: &[FieldName], key: &Key) -> Option<usize> {
        self.find_by(fields, key.hash_value(), |other| other.same(key))
    }

    fn find_by(
        &self,
        fields: &[FieldName],
        hash: u64,
        matches: impl Fn(&Key) -> bool,
    ) -> Option<usize> {
        self.0
            .get(&hash)?
            .iter()
            .copied()
            .find(|&position| matches(&fields[position].key))
    }
}

impl Shape {
    /// A shape with `fields`, in order.
    pub fn new(fields: impl Into<Box<[FieldName]>>) -> Self {
        Self {
            fields: fields.into(),
            index: OnceLock::new(),
            whole_for: OnceLock::new(),
        }
    }

    /// The fields' keys, in order.
    pub fn fields(&self) -> &[FieldName] {
        &self.fields
    }

    /// Whether `filter` keeps every key it has, as `keeps` says of each,
    /// remembering a yes: see [`Shape::whole_for`].
    pub(crate) fn kept_whole(
        &self,
        filter: &Arc<crate::key::KeyFilter>,
        keeps: impl Fn(&Key) -> bool,
    ) -> bool {
        /// The most filters a shape remembers.
        const REMEMBERED: usize = 8;
        let remembered = self.whole_for.get_or_init(Box::default);
        let known = remembered.lock().expect("never poisoned");
        if known.iter().any(|seen| Arc::ptr_eq(seen, filter)) {
            return true;
        }
        drop(known);
        let whole = self.fields.iter().all(|field| keeps(&field.key));
        if whole {
            let mut known = remembered.lock().expect("never poisoned");
            if known.len() < REMEMBERED {
                known.push(filter.clone());
            }
        }
        whole
    }

    /// Where the field whose key is `key` is.
    pub fn position(&self, key: &Key) -> Option<usize> {
        if self.fields.len() <= SEARCHED {
            return self.fields.iter().position(|field| field.key.same(key));
        }
        self.index().find(&self.fields, key)
    }

    fn position_named(&self, name: &str) -> Option<usize> {
        if self.fields.len() <= SEARCHED {
            return self.fields.iter().position(|field| field.key.is(name));
        }
        self.index()
            .find_by(&self.fields, Key::hash_name(name), |key| key.is(name))
    }

    fn index(&self) -> &KeyIndex {
        self.index
            .get_or_init(|| Box::new(KeyIndex::of(&self.fields)))
    }
}

/// The fields of an object being made, in order. A field whose key is the
/// same as one already there replaces it, key and value, in its place.
#[derive(Default)]
pub(crate) struct Gathered {
    names: Vec<FieldName>,
    values: Vec<Lazy>,
    /// Once there are more than [`SEARCHED`] fields, where each key is.
    index: Option<KeyIndex>,
}

impl Gathered {
    /// Where the field whose key is `key` is, if there is one.
    pub(crate) fn position(&self, key: &Key) -> Option<usize> {
        match &self.index {
            Some(index) => index.find(&self.names, key),
            None => self.names.iter().position(|made| made.key.same(key)),
        }
    }

    /// Adds a field, or replaces the one with the same key, keeping its
    /// place. Gives where the field it replaced was, if it did.
    pub(crate) fn put(&mut self, name: FieldName, value: Lazy) -> Option<usize> {
        if let Some(position) = self.position(&name.key) {
            self.names[position] = name;
            self.values[position] = value;
            return Some(position);
        }
        self.append(name, value);
        None
    }

    /// Adds a field known to have a new key.
    fn append(&mut self, name: FieldName, value: Lazy) {
        let position = self.names.len();
        if let Some(index) = &mut self.index {
            index.insert(&name.key, position);
        }
        self.names.push(name);
        self.values.push(value);
        if self.index.is_none() && self.names.len() > SEARCHED {
            self.index = Some(KeyIndex::of(&self.names));
        }
    }

    /// The object of the fields' keys, holding `values` in their place.
    pub(crate) fn finish_with(self, values: Vec<Lazy>) -> Object {
        Object::new(Arc::new(Shape::new(self.names)), values.into_boxed_slice())
    }

    /// The object of the fields.
    pub(crate) fn finish(self) -> Object {
        Object::new(
            Arc::new(Shape::new(self.names)),
            self.values.into_boxed_slice(),
        )
    }
}

/// An object: fields, each with a key, which is a name or any other value
/// that can be compared, holding a value that may not be computed yet.
///
/// An object never changes once made, and has no identity of its own. Its
/// fields are computed the first time they are needed, and at most once,
/// however many objects share them: a copy made by a spread shares the
/// original's fields.
#[derive(Clone, Debug)]
pub struct Object(Arc<ObjectData>);

#[derive(Debug)]
struct ObjectData {
    shape: Arc<Shape>,
    fields: Box<[Lazy]>,
    /// The conversion in the program's table that made it, or
    /// [`NOT_CONVERTED`]: converting it with that one again changes
    /// nothing.
    converted: u32,
    /// How many recipes deep its fields' kept recipes were the first time
    /// anything asked, or [`UNKNOWN_DEPTH`]: see [`Object::held_depth`].
    held_depth: AtomicU32,
    /// Its definitions of kinds other than `fn`, by their kinded keys, as
    /// `test@boots`, if it holds any. They are not fields: nothing that
    /// reads an object's fields sees them. See [`Object::definition`].
    /// Boxed twice, so that an object without them is no larger: with the
    /// conversion held in four bytes, as large as before it held them.
    definitions: Option<Box<Definitions>>,
}

/// An object's definitions of kinds other than `fn`, by their kinded keys.
type Definitions = Box<[(Arc<str>, Lazy)]>;

/// [`ObjectData::converted`] of an object no conversion made.
const NOT_CONVERTED: u32 = u32::MAX;

impl Drop for ObjectData {
    fn drop(&mut self) {
        let mut parts = std::mem::take(&mut self.fields).into_vec();
        if let Some(definitions) = self.definitions.take() {
            parts.extend(definitions.into_vec().into_iter().map(|(_, value)| value));
        }
        dismantle(parts);
    }
}

impl Value {
    /// The lazy values this value holds, if nothing else holds them through
    /// it: an object's fields or a list's items, taken out, so that
    /// dropping it has nothing left to do. See [`dismantle`].
    pub(crate) fn into_parts(self, taken: &mut Vec<Lazy>) {
        match self {
            Value::Object(object) => {
                if let Some(mut data) = Arc::into_inner(object.0) {
                    taken.extend(std::mem::take(&mut data.fields).into_vec());
                    if let Some(definitions) = data.definitions.take() {
                        taken.extend(definitions.into_vec().into_iter().map(|(_, value)| value));
                    }
                }
            }
            Value::List(list) => {
                if let Some(mut data) = Arc::into_inner(list.0) {
                    data.take_parts(taken);
                }
            }
            Value::Function(function) => {
                if let Some(mut data) = Arc::into_inner(function.0) {
                    taken.extend(std::mem::take(&mut data.outer).into_vec());
                    taken.extend(data.this.take());
                }
            }
            Value::Marked(marked) => {
                if let Some(marked) = Arc::into_inner(marked) {
                    marked.value.into_parts(taken);
                }
            }
            _ => {}
        }
    }
}

/// A list: items in order, each holding a value that may not be computed
/// yet.
///
/// A list never changes once made. Each item is computed the first time it
/// is needed, and at most once, however many lists share it: joining or
/// slicing lists shares their items. A slice is a view of the list it is
/// taken from: it shares that list's slots, and copies none.
///
/// Its length is lazy too. A list is the items known now, and, if more
/// can follow, its rest: a lazy value whose value is the list of the items
/// after them, which can have a rest of its own. A list whose length is
/// known has no rest. A list's progress is its chain of rests, each a lazy
/// value like any other, so it is computed once, shared between threads,
/// set aside when a strand is cut, and remembers its failure. See
/// `docs/design/lazy-lists.md`.
#[derive(Clone, Debug)]
pub struct List(Arc<ListData>);

#[derive(Debug)]
struct ListData {
    known: Known,
    /// The items after `known`, if they are not known yet.
    rest: Option<Box<Rest>>,
    /// How many recipes deep its own items' kept recipes were when it or a
    /// view of it was first asked, or [`UNKNOWN_DEPTH`]: so that neither a
    /// view, of which `next()` makes one for each item, nor the list handed
    /// on again, counts its items again. See [`List::held_depth`].
    viewed_depth: AtomicU32,
}

/// The items of a list after those it knows.
#[derive(Debug)]
struct Rest {
    /// A lazy value whose value is a list: the items after the known ones.
    cell: Lazy,
    /// Every item of the list, once each rest down the chain has been
    /// computed, so that reading a finished list costs what reading one
    /// whose length was known does.
    whole: OnceLock<List>,
    /// Only allocated on long seeks or unfinished length checks. Holds
    /// weak positions and, for repeated slices, blocks of reached slots.
    index: OnceLock<Box<list_index::Index>>,
}

/// What [`ListData::viewed_depth`] and [`ObjectData::held_depth`] hold
/// until anything asks.
const UNKNOWN_DEPTH: u32 = u32::MAX;

/// The deepest of the depths of `items`' kept recipes.
fn deepest(items: &[Lazy]) -> u32 {
    items.iter().map(Lazy::depth).max().unwrap_or(0)
}

/// A list's items.
#[derive(Debug)]
enum Known {
    /// Iterator steps and item/rest pairs fit in the space of a view.
    One(Lazy),
    Pair([Lazy; 2]),
    /// Slots of its own.
    Own(Box<[Lazy]>),
    /// Flat blocks shared with preceding versions, combined on demand.
    Joined(Box<joined::Joined>),
    /// Slots `from..to` of `base`'s, which are its own: a view.
    View {
        base: List,
        from: u32,
        to: u32,
    },
}

impl ListData {
    /// Add the slots directly to the teardown stack. In particular, a
    /// chain of single-item steps needs no per-step buffer to drop it.
    fn take_parts(&mut self, parts: &mut Vec<Lazy>) {
        match std::mem::replace(&mut self.known, Known::Own(Box::default())) {
            Known::One(item) => parts.push(item),
            Known::Pair(items) => parts.extend(items),
            Known::Own(items) if parts.capacity() == 0 => *parts = items.into_vec(),
            Known::Own(items) => parts.extend(items.into_vec()),
            Known::Joined(mut joined) => joined.take_parts(parts),
            Known::View { base, .. } => Value::List(base).into_parts(parts),
        }
        if let Some(rest) = self.rest.take() {
            let Rest { cell, whole, .. } = *rest;
            if let Some(whole) = whole.into_inner() {
                Value::List(whole).into_parts(parts);
            }
            parts.push(cell);
        }
    }
}

impl Drop for ListData {
    fn drop(&mut self) {
        let mut parts = Vec::new();
        self.take_parts(&mut parts);
        dismantle(parts);
    }
}

/// What a [`Cursor`] finds next.
pub(crate) enum Next {
    /// An item.
    Item(Lazy),
    /// The end of the list.
    End,
    /// A rest that must be computed before the cursor can go on.
    Need(Lazy),
}

/// A position in a list, which walks its chain of rests, reading each
/// rest only once it has been computed.
#[derive(Clone, Debug)]
pub(crate) struct Cursor {
    /// The part of the list the position is in.
    part: List,
    /// The position in that part's known items.
    at: usize,
    /// The position in the whole list.
    position: usize,
}

impl Cursor {
    /// The start of `list`.
    pub(crate) fn new(list: &List) -> Self {
        Self::at(list, 0)
    }

    /// Position `at` among `list`'s known items, which counts as position
    /// 0.
    pub(crate) fn at(list: &List, at: usize) -> Self {
        Self {
            part: list.clone(),
            at,
            position: 0,
        }
    }

    /// The position in the whole list.
    pub(crate) fn position(&self) -> usize {
        self.position
    }

    /// The part of the list the cursor is in, and its position in that
    /// part's known items.
    pub(crate) fn part(&self) -> (&List, usize) {
        (&self.part, self.at)
    }

    /// Moves into the next part if this one's known items are used up and
    /// its rest is computed. Gives the rest if it must be computed first,
    /// and `false` at the end.
    fn settle(&mut self) -> Result<bool, Lazy> {
        loop {
            let len = self.part.known_len();
            if self.at < len {
                return Ok(true);
            }
            let Some(rest) = &self.part.0.rest else {
                return Ok(false);
            };
            if let Some(whole) = rest.whole.get() {
                // The rest's items follow the known ones in the whole.
                self.part = whole.clone();
                self.at = len;
                continue;
            }
            match rest.cell.computed() {
                Some(Value::List(next)) => {
                    self.part = next.clone();
                    self.at = 0;
                }
                Some(_) => unreachable!("a list's rest is a list"),
                None => return Err(rest.cell.clone()),
            }
        }
    }

    /// The next item, moving past it.
    pub(crate) fn next(&mut self) -> Next {
        match self.settle() {
            Ok(true) => {
                let item = self
                    .part
                    .known_item(self.at)
                    .expect("the cursor found an item")
                    .clone();
                self.at += 1;
                self.position += 1;
                Next::Item(item)
            }
            Ok(false) => Next::End,
            Err(rest) => Next::Need(rest),
        }
    }

    /// Moves to position `target`, or to the end if it is sooner, without
    /// computing an item: `Ok(true)` if there is an item at `target`,
    /// `Ok(false)` at the end, and the rest to compute otherwise.
    pub(crate) fn reach(&mut self, target: usize) -> Result<bool, Lazy> {
        loop {
            if !self.settle()? {
                return Ok(false);
            }
            if self.position >= target {
                return Ok(true);
            }
            let step = (self.part.known_len() - self.at).min(target - self.position);
            self.at += step;
            self.position += step;
        }
    }
}

impl List {
    /// The item at `index`, without computing it, if the list's items up
    /// to it have been reached.
    pub fn lazy_item(&self, index: usize) -> Option<crate::LazyValue> {
        self.item(index).ok().flatten().map(crate::LazyValue)
    }

    pub(crate) fn new(items: impl Into<Box<[Lazy]>>) -> Self {
        Self::with_rest(items, None)
    }

    /// One known slot, optionally followed by the rest of a lazy sequence.
    pub(crate) fn one(item: Lazy, rest: Option<Lazy>) -> Self {
        Self::made(Known::One(item), rest)
    }

    /// Two slots, as returned by an iterator or an object's entries.
    pub(crate) fn pair(first: Lazy, second: Lazy) -> Self {
        Self::made(Known::Pair([first, second]), None)
    }

    /// Map the currently known part of a lazy sequence. It often contains
    /// just one item, with the next item in its own lazy rest.
    pub(crate) fn mapped(
        items: &[Lazy],
        mut map: impl FnMut(&Lazy) -> Lazy,
        rest: Option<Lazy>,
    ) -> Self {
        let known = match items {
            [item] => Known::One(map(item)),
            [first, second] => Known::Pair([map(first), map(second)]),
            items => Known::Own(items.iter().map(map).collect()),
        };
        Self::made(known, rest)
    }

    /// A list of `items`, followed by the items of the list `rest` gives,
    /// if any.
    pub(crate) fn with_rest(items: impl Into<Box<[Lazy]>>, rest: Option<Lazy>) -> Self {
        Self::made(Known::Own(items.into()), rest)
    }

    fn made(known: Known, rest: Option<Lazy>) -> Self {
        Self(Arc::new(ListData {
            known,
            rest: rest.map(|cell| {
                Box::new(Rest {
                    cell,
                    whole: OnceLock::new(),
                    index: OnceLock::new(),
                })
            }),
            viewed_depth: AtomicU32::new(UNKNOWN_DEPTH),
        }))
    }

    /// The known items of `self` from `from`, sharing its slots, followed
    /// by the items of the list `rest` gives, if any.
    pub(crate) fn known_from(&self, from: usize, rest: Option<Lazy>) -> Self {
        self.known_range(from, self.known_len(), rest)
    }

    /// The known items `from..to` of `self`, sharing its slots, followed
    /// by the items of the list `rest` gives, if any.
    pub(crate) fn known_range(&self, from: usize, to: usize, rest: Option<Lazy>) -> Self {
        if from == to {
            return Self::with_rest(Vec::new(), rest);
        }
        let (base, from, to) = self.view_of(from, to);
        Self::made(Known::View { base, from, to }, rest)
    }

    /// Its rest, if its length is not known when it was made.
    pub(crate) fn rest(&self) -> Option<&Lazy> {
        self.0.rest.as_ref().map(|rest| &rest.cell)
    }

    /// The lazy values it holds: its known items, then its rest, if any.
    pub(crate) fn parts(&self) -> impl Iterator<Item = &Lazy> {
        self.known().iter().chain(self.rest())
    }

    /// How many recipes deep its items' kept recipes are: the deepest of
    /// their depths, as they were the first time anything asked, so that a
    /// long list handed on many times is counted once. A view gives its
    /// base's, which counts items the view does not hold: an
    /// approximation on the side of finding fingerprints sooner, as
    /// [`crate::value_identity`] allows. An item computed after the first
    /// ask may be deeper than counted: it holds its own depth, which
    /// bounds what it keeps. A step that finds a rest, and holds the list
    /// it reads, counts it so, as each rest it makes holds the same list.
    pub(crate) fn held_depth(&self) -> u32 {
        let known = match &self.0.known {
            Known::One(_) | Known::Pair(_) | Known::Own(_) | Known::Joined(_) => {
                self.viewed_depth()
            }
            Known::View { base, .. } => base.viewed_depth(),
        };
        known.max(self.rest().map_or(0, Lazy::depth))
    }

    /// The depth of its own slots, counted the first time it is asked.
    fn viewed_depth(&self) -> u32 {
        let viewed = &self.0.viewed_depth;
        match viewed.load(Ordering::Relaxed) {
            UNKNOWN_DEPTH => {
                let depth = match &self.0.known {
                    Known::Joined(joined) => joined.depth(),
                    _ => deepest(self.known()),
                }
                .min(UNKNOWN_DEPTH - 1);
                viewed.store(depth, Ordering::Relaxed);
                depth
            }
            depth => depth,
        }
    }

    /// The items known when it was made: every item, if it has no rest.
    pub(crate) fn known(&self) -> &[Lazy] {
        match &self.0.known {
            Known::One(item) => std::slice::from_ref(item),
            Known::Pair(items) => items,
            Known::Own(items) => items,
            Known::Joined(joined) => joined.slots(),
            Known::View { base, from, to } => &base.known()[*from as usize..*to as usize],
        }
    }

    /// Count or read the known items without flattening a join.
    pub(crate) fn known_len(&self) -> usize {
        match &self.0.known {
            Known::One(_) => 1,
            Known::Pair(_) => 2,
            Known::Own(items) => items.len(),
            Known::Joined(joined) => joined.len,
            Known::View { from, to, .. } => (*to - *from) as usize,
        }
    }

    fn known_item(&self, at: usize) -> Option<&Lazy> {
        match &self.0.known {
            Known::One(item) => (at == 0).then_some(item),
            Known::Pair(items) => items.get(at),
            Known::Own(items) => items.get(at),
            Known::Joined(joined) => joined.get(at),
            Known::View { base, from, to } => {
                if at >= (*to - *from) as usize {
                    return None;
                }
                base.known_item(*from as usize + at)
            }
        }
    }

    /// Every item, if its length is known: it has no rest, or each rest
    /// down its chain has been computed. Reading a finished list's items
    /// the first time keeps them, so that later reads cost no more than
    /// reading a list with no rest.
    pub(crate) fn finished(&self) -> Option<&[Lazy]> {
        let Some(rest) = &self.0.rest else {
            return Some(self.known());
        };
        if let Some(whole) = rest.whole.get() {
            return Some(whole.known());
        }
        if rest.index.get().is_some_and(|index| index.unfinished()) {
            return None;
        }
        let parts = self.finished_parts()?;
        let whole = rest.whole.get_or_init(|| {
            let mut items = Vec::with_capacity(parts.iter().map(|part| part.known_len()).sum());
            for part in parts {
                items.extend_from_slice(part.known());
            }
            List::new(items)
        });
        if let Some(index) = rest.index.get() {
            index.forget_range();
        }
        Some(whole.known())
    }

    /// Choose a partition once, before copying any items. If another
    /// reader finishes a suffix in the meantime, its cached whole must
    /// not replace a single part while the remaining parts are copied too.
    fn finished_parts(&self) -> Option<Vec<&List>> {
        let mut parts = Vec::new();
        let mut part = self;
        loop {
            let Some(rest) = &part.0.rest else {
                parts.push(part);
                return Some(parts);
            };
            if let Some(whole) = rest.whole.get() {
                parts.push(whole);
                return Some(parts);
            }
            parts.push(part);
            let Some(Value::List(next)) = rest.cell.computed() else {
                self.stopped_after(parts.len(), part);
                return None;
            };
            part = next;
        }
    }

    /// The base and the positions in it of its known items `from..to`.
    fn view_of(&self, from: usize, to: usize) -> (List, u32, u32) {
        let (base, offset) = match &self.0.known {
            Known::One(_) | Known::Pair(_) | Known::Own(_) | Known::Joined(_) => (self.clone(), 0),
            Known::View { base, from, .. } => (base.clone(), *from as usize),
        };
        let position =
            |at: usize| u32::try_from(offset + at).expect("lists are shorter than 2 ** 32");
        (base, position(from), position(to))
    }

    /// Its items `from..to` of the finished list, which must be in range,
    /// sharing its slots.
    pub(crate) fn slice(&self, from: usize, to: usize) -> List {
        let source = match &self.0.rest {
            None => self,
            Some(rest) => {
                self.finished()
                    .expect("a list is finished before it is sliced");
                rest.whole.get().expect("a finished list keeps its items")
            }
        };
        if from == 0 && to == source.known_len() && source.0.rest.is_none() {
            return source.clone();
        }
        let (base, from, to) = source.view_of(from, to);
        Self::made(Known::View { base, from, to }, None)
    }

    /// How many items it has, if its length is known: it has no rest, or
    /// each rest down its chain has been computed.
    pub fn len(&self) -> Option<usize> {
        match self.rest() {
            None => Some(self.known_len()),
            Some(_) => self.finished().map(<[Lazy]>::len),
        }
    }

    /// A single item after the length is known, including an index
    /// counted from the end. A joined list need not be flattened.
    pub(crate) fn finished_item(&self, at: usize) -> &Lazy {
        match self.rest() {
            None => self
                .known_item(at)
                .expect("index checked against the length"),
            Some(_) => &self.finished().expect("its end was reached")[at],
        }
    }

    /// Whether it has no items, if that is known without computing a rest.
    pub fn is_empty(&self) -> Option<bool> {
        match Cursor::new(self).reach(0) {
            Ok(found) => Some(!found),
            Err(_) => None,
        }
    }

    /// The value of the item at `index`, if the list has been reached as
    /// far as it and it has been computed.
    pub fn get(&self, index: usize) -> Option<Value> {
        self.lazy_item(index)?.0.value()
    }
}

/// A range of integers: from `start`, up to `end`, which it includes if it
/// is inclusive. A range in a slice can leave out either end.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Range {
    /// Where it starts, if it says.
    pub start: Option<Int>,
    /// Where it ends, if it says.
    pub end: Option<Int>,
    /// Whether it includes its end.
    pub inclusive: bool,
}

impl fmt::Display for Range {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(start) = &self.start {
            write!(f, "{start}")?;
        }
        f.write_str(if self.inclusive { "..=" } else { ".." })?;
        if let Some(end) = &self.end {
            write!(f, "{end}")?;
        }
        Ok(())
    }
}

impl Object {
    /// The field at `index`, without computing it.
    pub fn lazy_field(&self, index: usize) -> Option<crate::LazyValue> {
        self.fields().get(index).cloned().map(crate::LazyValue)
    }

    pub(crate) fn new(shape: Arc<Shape>, fields: Box<[Lazy]>) -> Self {
        debug_assert_eq!(shape.fields().len(), fields.len(), "one value per field");
        Self(Arc::new(ObjectData {
            shape,
            fields,
            converted: NOT_CONVERTED,
            held_depth: AtomicU32::new(UNKNOWN_DEPTH),
            definitions: None,
        }))
    }

    /// The object, holding `definitions` of kinds other than `fn`, by their
    /// kinded keys, if nothing else holds it yet; an object made just now
    /// is not held.
    pub(crate) fn with_definitions(mut self, definitions: Vec<(Arc<str>, Lazy)>) -> Self {
        if definitions.is_empty() {
            return self;
        }
        let data = Arc::get_mut(&mut self.0).expect("an object given its definitions is new");
        data.definitions = Some(Box::new(definitions.into_boxed_slice()));
        self
    }

    /// Its definitions of kinds other than `fn`, by their kinded keys, in
    /// the order they were declared. They are not fields.
    pub(crate) fn definitions(&self) -> &[(Arc<str>, Lazy)] {
        self.0
            .definitions
            .as_deref()
            .map_or(&[], |definitions| &**definitions)
    }

    /// Its definition of a kind with key `key`, as `test@boots`, if it has
    /// one.
    pub(crate) fn definition(&self, key: &str) -> Option<&Lazy> {
        self.definitions()
            .iter()
            .find(|(own, _)| &**own == key)
            .map(|(_, value)| value)
    }

    /// How many recipes deep its fields' kept recipes are: the deepest of
    /// their depths, as they were the first time anything asked, so that a
    /// large object handed on many times is counted once, as a list is. A
    /// field computed after the first ask may be deeper than counted: it
    /// holds its own depth, which bounds what it keeps.
    pub(crate) fn held_depth(&self) -> u32 {
        let held = &self.0.held_depth;
        match held.load(Ordering::Relaxed) {
            UNKNOWN_DEPTH => {
                let depth = deepest(&self.0.fields).min(UNKNOWN_DEPTH - 1);
                held.store(depth, Ordering::Relaxed);
                depth
            }
            depth => depth,
        }
    }

    /// The conversion in the program's table that made it, if one did.
    pub(crate) fn converted(&self) -> Option<u32> {
        (self.0.converted != NOT_CONVERTED).then_some(self.0.converted)
    }

    /// The object, recorded as made by conversion `index` of the program's
    /// table, if nothing else holds it yet.
    pub(crate) fn mark_converted(mut self, index: u32) -> Self {
        if let Some(data) = Arc::get_mut(&mut self.0) {
            debug_assert_ne!(index, NOT_CONVERTED, "fewer than 2 ** 32 - 1 conversions");
            data.converted = index;
        }
        self
    }

    /// The object's shape.
    pub fn shape(&self) -> &Shape {
        &self.0.shape
    }

    /// Its shape, to share with another object of the same keys.
    pub(crate) fn shape_arc(&self) -> Arc<Shape> {
        self.0.shape.clone()
    }

    pub(crate) fn fields(&self) -> &[Lazy] {
        &self.0.fields
    }

    /// The value of the field at `index`, if it has been computed.
    pub fn field(&self, index: usize) -> Option<Value> {
        self.0.fields.get(index)?.value()
    }

    /// The value of the field named `name`, if there is one and it has been
    /// computed.
    pub fn get(&self, name: &str) -> Option<Value> {
        let index = self.shape().position_named(name)?;
        self.field(index)
    }

    /// Whether the object has no fields.
    pub fn is_empty(&self) -> bool {
        self.0.fields.is_empty()
    }
}

impl Value {
    /// Whether the value is the empty object, `{}`, which is what a block
    /// with nothing to give gives.
    pub fn is_empty_object(&self) -> bool {
        matches!(self, Value::Object(object) if object.is_empty())
    }

    /// The text the value stands for in a string it is interpolated into,
    /// if it has one: a string's own text, or a number or boolean as it is
    /// written.
    pub fn to_text(&self) -> Option<String> {
        let mut text = String::new();
        self.append_text(&mut text)?;
        Some(text)
    }

    /// Write an interpolation straight into the enclosing string.
    fn append_text(&self, text: &mut String) -> Option<()> {
        match self.plain_ref() {
            Value::String(value) => text.push_str(value),
            Value::Int(value) => write!(text, "{value}").expect("writing to a string"),
            Value::Float(value) => write!(text, "{value}").expect("writing to a string"),
            Value::Bool(value) => text.push_str(if *value { "true" } else { "false" }),
            Value::None
            | Value::Bytes(_)
            | Value::List(_)
            | Value::Range(_)
            | Value::SteppedRange(_)
            | Value::Object(_)
            | Value::Function(_)
            | Value::Marked(_)
            | Value::Type(_)
            | Value::Extern(_) => return None,
        }
        Some(())
    }

    /// The values on the evaluator's stack have already been computed.
    /// Borrow them, including long string operands, until the result is ready.
    pub(crate) fn interpolate(texts: &[Arc<str>], values: &[Value]) -> Arc<str> {
        debug_assert_eq!(texts.len(), values.len() + 1);
        if let [value] = values
            && texts[0].is_empty()
            && texts[1].is_empty()
            && let Value::String(text) = value.plain_ref()
        {
            return text.clone();
        }
        let mut text = texts[0].to_string();
        for (value, after) in values.iter().zip(&texts[1..]) {
            value
                .append_text(&mut text)
                .expect("the checker guarantees a value with text");
            text.push_str(after);
        }
        text.into()
    }
}

/// Writes `bytes` in lower-case hex, two digits for each.
pub(crate) fn write_hex(f: &mut impl fmt::Write, bytes: &[u8]) -> fmt::Result {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut text = [0; 128];
    for chunk in bytes.chunks(text.len() / 2) {
        for (&byte, pair) in chunk.iter().zip(text.chunks_exact_mut(2)) {
            pair[0] = DIGITS[usize::from(byte >> 4)];
            pair[1] = DIGITS[usize::from(byte & 15)];
        }
        let hex = std::str::from_utf8(&text[..chunk.len() * 2]).expect("hex digits are ASCII");
        f.write_str(hex)?;
    }
    Ok(())
}

/// Writes `text` as a string literal that stands for it: in quotes, with
/// escapes for quotes, backslashes and control characters, and braces
/// doubled so that they are not read as interpolations.
fn write_string_literal(f: &mut impl fmt::Write, text: &str) -> fmt::Result {
    f.write_char('"')?;
    let mut start = 0;
    for (at, c) in text.char_indices() {
        let escape = match c {
            '"' => Some("\\\""),
            '\\' => Some("\\\\"),
            '\n' => Some("\\n"),
            '\r' => Some("\\r"),
            '\t' => Some("\\t"),
            '{' => Some("{{"),
            '}' => Some("}}"),
            c if c.is_control() => None,
            _ => continue,
        };
        if start < at {
            f.write_str(&text[start..at])?;
        }
        match escape {
            Some(escape) => f.write_str(escape)?,
            None => write!(f, "\\u{{{:X}}}", u32::from(c))?,
        }
        start = at + c.len_utf8();
    }
    if start < text.len() {
        f.write_str(&text[start..])?;
    }
    f.write_char('"')
}

/// Shows a value in its debug form, as it would be written: `{ a = 1; b =
/// "x" }`.
///
/// The value must have been computed in full, as [`evaluate`] does; a field
/// that has not been computed shows as `…`. Writing does not recurse, so
/// values nested however deeply can be shown.
///
/// [`evaluate`]: crate::evaluate
impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_shown(f, self, &|_| None)
    }
}

/// The debug form of `value`, as [`Value`]'s `Display` writes it, but with
/// the form `own` gives for a marked value in place of the language's: the
/// form a type with an `impl` of `Debug` of its own gives.
pub(crate) fn write_shown<'a>(
    f: &mut impl fmt::Write,
    value: &Value,
    own: &dyn Fn(&Arc<Marked>) -> Option<&'a str>,
) -> fmt::Result {
    /// One continuation per enclosing value. Borrow the original slots
    /// and stream the output, even for a long list or a wide object.
    enum Piece<'v> {
        Value(&'v Value),
        EndMark,
        Object(&'v Object, usize),
        List {
            part: &'v List,
            at: usize,
            first: bool,
        },
    }

    let mut next = Some(Piece::Value(value));
    let mut pieces = Vec::new();
    while let Some(piece) = next.take().or_else(|| pieces.pop()) {
        let value = match piece {
            Piece::Value(value) => Some(value),
            Piece::EndMark => {
                f.write_str(" }")?;
                continue;
            }
            Piece::Object(object, at) => {
                let Some(field) = object.fields().get(at) else {
                    f.write_str(if at == 0 { "{}" } else { " }" })?;
                    continue;
                };
                let name = &object.shape().fields()[at].written;
                let separator = if at == 0 { "{ " } else { "; " };
                write!(f, "{separator}{name} = ")?;
                pieces.push(Piece::Object(object, at + 1));
                field.computed()
            }
            Piece::List { part, at, first } => {
                let Some(item) = part.known_item(at) else {
                    match part.rest().map(Lazy::computed) {
                        Some(Some(Value::List(part))) => {
                            next = Some(Piece::List { part, at: 0, first })
                        }
                        Some(Some(_)) => unreachable!("a list's rest is a list"),
                        Some(None) => f.write_str(if first { "…]" } else { ", …]" })?,
                        None => f.write_char(']')?,
                    }
                    continue;
                };
                if !first {
                    f.write_str(", ")?;
                }
                pieces.push(Piece::List {
                    part,
                    at: at + 1,
                    first: false,
                });
                item.computed()
            }
        };
        let Some(value) = value else {
            f.write_str("…")?;
            continue;
        };
        match value {
            Value::Marked(marked) if let Some(text) = own(marked) => f.write_str(text)?,
            Value::Int(value) => write!(f, "{value}")?,
            Value::Float(value) => write!(f, "{value}")?,
            Value::Bool(value) => write!(f, "{value}")?,
            Value::String(text) => write_string_literal(f, text)?,
            // As it is made, since bytes have no literal.
            Value::Bytes(bytes) => {
                f.write_str("Bytes.fromHex(\"")?;
                write_hex(f, bytes)?;
                f.write_str("\")")?;
            }
            Value::None => f.write_str("none")?,
            Value::Range(range) => write!(f, "{range}")?,
            Value::SteppedRange(range) => write!(f, "{range}")?,
            Value::Function(function) => write!(f, "<fn {}>", function.name())?,
            Value::Type(ty) => write!(f, "{ty}")?,
            // As its host shows it.
            Value::Extern(host) => f.write_str(&host.data().debug())?,
            // As it is made: `Version{ "1.3" }`, `Rectangle{ width = 3 }`.
            Value::Marked(marked) => {
                f.write_str(marked.mark.display_name())?;
                match &marked.value {
                    Value::Object(object) => next = Some(Piece::Object(object, 0)),
                    inner => {
                        f.write_str("{ ")?;
                        pieces.push(Piece::EndMark);
                        next = Some(Piece::Value(inner));
                    }
                }
            }
            Value::List(list) => {
                f.write_char('[')?;
                next = Some(Piece::List {
                    part: list,
                    at: 0,
                    first: true,
                });
            }
            Value::Object(object) => next = Some(Piece::Object(object, 0)),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn numbers(count: i64) -> List {
        List::new(
            (0..count)
                .map(|n| Lazy::done(Value::from(n)))
                .collect::<Vec<_>>(),
        )
    }

    #[test]
    #[cfg(target_pointer_width = "64")]
    fn inline_iterator_slots_do_not_enlarge_other_lists() {
        assert!(std::mem::size_of::<Known>() <= 24);
        assert!(std::mem::size_of::<ListData>() <= 40);
    }

    #[test]
    fn one_and_two_slots_stay_shared_through_views_and_joins() {
        let first = Lazy::done(Value::from(1));
        let second = Lazy::done(Value::from(2));
        let pair = List::pair(first.clone(), second.clone());
        assert_eq!(pair.known_len(), 2);
        assert!(pair.known_item(2).is_none());
        let last = pair.slice(1, 2);
        assert!(last.finished_item(0).same(&second));
        let rest = Lazy::done(Value::List(pair.clone()));
        let list = List::one(first.clone(), Some(rest));
        assert_eq!(list.known_len(), 1);
        assert!(list.known_item(1).is_none());
        assert_eq!(Value::List(list.clone()).to_string(), "[1, 1, 2]");
        assert!(list.finished_item(2).same(&second));
        let pair = List::mapped(pair.known(), Clone::clone, None);
        let joined = numbers(128).appended(&pair).unwrap();
        assert!(joined.finished_item(128).same(&first));
        assert!(joined.finished_item(129).same(&second));
    }

    #[test]
    fn an_object_is_no_larger_for_the_definitions_it_can_hold() {
        // Its shape, its fields, its conversion and depth, and one pointer
        // for definitions: with an `Arc`'s two counts, 56 bytes, which the
        // allocator gives the same chunk as before objects held them.
        assert_eq!(std::mem::size_of::<ObjectData>(), 40);
    }

    #[test]
    fn host_objects_keep_the_first_key_and_last_value_across_the_index_threshold() {
        for count in [1, SEARCHED - 1, SEARCHED, 4 * SEARCHED] {
            let integer = Key::from_value(Value::from(1_i64));
            let float = Key::from_value(Value::Float(Float::new(1.0).unwrap()));
            let named = (0..count).map(|i| (Key::from(format!("n{i}")), Value::from(i as i64)));
            let fields = [(integer.clone(), Value::None)]
                .into_iter()
                .chain(named)
                .chain([
                    (float.clone(), Value::from(-1_i64)),
                    (Key::from("n0"), Value::from(-2_i64)),
                ]);
            let Value::Object(object) = Value::object(fields) else {
                unreachable!()
            };
            assert_eq!(object.shape().fields().len(), count + 1);
            assert!(matches!(
                object.shape().fields()[0].key.to_value(),
                Value::Int(_)
            ));
            assert_eq!(object.shape().position(&float), Some(0));
            assert_eq!(object.field(0).unwrap().to_string(), "-1");
            assert_eq!(object.get("n0").unwrap().to_string(), "-2");
            assert!(object.get("missing").is_none());
            for i in 1..count {
                assert_eq!(
                    object.get(&format!("n{i}")).unwrap().to_string(),
                    i.to_string()
                );
            }
        }
    }

    #[test]
    fn a_slice_shares_its_slots_and_a_slice_of_it_shares_the_same_base() {
        let list = numbers(10);
        let middle = list.slice(2, 8);
        let inner = middle.slice(1, 3);
        assert_eq!(inner.len(), Some(2));
        assert!(inner.known()[0].same(&list.known()[3]));
        let Known::View { base, from, to } = &inner.0.known else {
            panic!("a view")
        };
        assert!(
            Arc::ptr_eq(&base.0, &list.0),
            "a view of a view is a view of the base"
        );
        assert_eq!((*from, *to), (3, 5));
        assert!(
            Arc::ptr_eq(&list.slice(0, 10).0, &list.0),
            "the whole list is itself"
        );
    }

    #[test]
    fn dropping_a_long_chain_of_views_does_not_recurse() {
        let mut list = numbers(1_000_000);
        for _ in 0..1_000_000 {
            let rest = list.slice(1, list.known().len());
            list = rest;
        }
        assert_eq!(list.is_empty(), Some(true));
        drop(list);
    }

    /// A list of `count` numbers, each in a part of its own, every rest
    /// computed.
    fn chain(count: i64) -> List {
        let mut list = List::new(Vec::new());
        for n in (0..count).rev() {
            let rest = Lazy::done(Value::List(list));
            list = List::one(Lazy::done(Value::from(n)), Some(rest));
        }
        list
    }

    #[test]
    fn finishing_a_suffix_between_traversal_and_copy_preserves_the_partition() {
        let list = chain(4);
        let parts = list.finished_parts().unwrap();
        assert_eq!(parts.len(), 5);
        // A second reader publishes its cache after the first traverses.
        assert_eq!(parts[1].len(), Some(3));
        assert_eq!(parts.iter().map(|p| p.known().len()).sum::<usize>(), 4);
        // A later traversal can take the shortcut.
        assert_eq!(list.finished_parts().unwrap().len(), 2);
        assert_eq!(list.len(), Some(4));
        assert_eq!(list.get(3).unwrap().to_string(), "3");
    }

    #[test]
    fn a_chain_of_rests_is_read_kept_whole_and_dropped_without_recursing() {
        let list = chain(1_000_000);
        let mut cursor = Cursor::new(&list);
        assert!(matches!(cursor.reach(999_999), Ok(true)));
        assert!(matches!(cursor.next(), Next::Item(_)));
        assert!(matches!(cursor.next(), Next::End));
        assert_eq!(list.len(), Some(1_000_000));
        assert_eq!(
            list.get(123_456).map(|value| value.to_string()),
            Some("123456".into())
        );
        let from = list.known_from(1, list.rest().cloned());
        assert_eq!(from.len(), Some(999_999));
        drop(from);
        drop(list);
    }

    #[test]
    fn a_rest_not_computed_stops_a_cursor_and_shows_as_more() {
        // Any value not computed stands in for a rest.
        let rest = Lazy::entry();
        let list = List::with_rest(vec![Lazy::done(Value::from(1))], Some(rest.clone()));
        let mut cursor = Cursor::new(&list);
        assert!(matches!(cursor.next(), Next::Item(_)));
        assert!(matches!(cursor.next(), Next::Need(found) if found.same(&rest)));
        assert_eq!(list.len(), None);
        assert_eq!(list.is_empty(), Some(false));
        assert_eq!(Value::List(list).to_string(), "[1, …]");
    }

    #[test]
    fn hex_writes_two_lowercase_digits_across_chunk_boundaries() {
        let bytes: Vec<u8> = (0..=255).collect();
        let expected: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
        for len in [0, 1, 63, 64, 65, 127, 128, 129, 255, 256] {
            let mut actual = String::new();
            write_hex(&mut actual, &bytes[..len]).unwrap();
            assert_eq!(actual, expected[..len * 2]);
        }
    }

    #[test]
    fn string_literal_runs_preserve_unicode_around_escapes() {
        let text = "左\n\t\r\\\"{🦀}\u{0}\u{7f}\u{9f}右";
        assert_eq!(
            Value::from(text).to_string(),
            r#""左\n\t\r\\\"{{🦀}}\u{0}\u{7F}\u{9F}右""#
        );
        assert_eq!(Value::from("").to_string(), "\"\"");
    }

    #[test]
    fn displaying_partial_parts_keeps_unknown_items_and_rests_separate() {
        let last = List::with_rest(vec![Lazy::entry()], Some(Lazy::entry()));
        let empty = List::with_rest(vec![], Some(Lazy::done(Value::List(last))));
        let first = List::with_rest(
            vec![Lazy::done(Value::from(1))],
            Some(Lazy::done(Value::List(empty))),
        );
        let object = Value::object([
            ("some", Value::List(first)),
            ("empty", Value::List(List::new(Vec::new()))),
        ]);
        assert_eq!(object.to_string(), "{ some = [1, …, …]; empty = [] }");
        let unfinished = List::with_rest(vec![], Some(Lazy::entry()));
        assert_eq!(Value::List(unfinished).to_string(), "[…]");
    }

    #[test]
    fn displaying_lists_respects_caches_views_and_join_boundaries() {
        let list = chain(4);
        assert_eq!(list.len(), Some(4));
        assert_eq!(Value::List(list).to_string(), "[0, 1, 2, 3]");
        let joined = numbers(64).appended(&numbers(4)).unwrap();
        assert_eq!(
            Value::List(joined.slice(62, 67)).to_string(),
            "[62, 63, 0, 1, 2]"
        );
    }

    #[test]
    fn displaying_deeply_nested_values_uses_an_explicit_stack() {
        let mut value = Value::from(1);
        for _ in 0..20_000 {
            value = Value::List(List::new(vec![Lazy::done(value)]));
        }
        let text = value.to_string();
        assert_eq!(
            text,
            format!("{}1{}", "[".repeat(20_000), "]".repeat(20_000))
        );
    }

    #[test]
    fn a_view_counts_its_base_once() {
        let list = numbers(3);
        let view = list.slice(1, 3);
        assert_eq!(view.held_depth(), list.held_depth());
        assert_eq!(
            list.0.viewed_depth.load(Ordering::Relaxed),
            view.held_depth()
        );
    }

    #[test]
    fn a_list_and_an_object_count_their_depth_once() {
        // Handed on, a large value is not counted again each time: an
        // item made deeper afterwards does not change what it gives.
        let items: Vec<Lazy> = (0..3).map(|n| Lazy::done(Value::from(n))).collect();
        items[1].set_depth(5);
        let list = List::new(items.clone());
        assert_eq!(list.held_depth(), 5);
        items[2].set_depth(9);
        assert_eq!(list.held_depth(), 5);

        let Value::Object(object) = Value::object([("a", Value::from(1)), ("b", Value::from(2))])
        else {
            panic!("an object")
        };
        object.fields()[0].set_depth(5);
        assert_eq!(object.held_depth(), 5);
        object.fields()[1].set_depth(9);
        assert_eq!(object.held_depth(), 5);
    }
}
