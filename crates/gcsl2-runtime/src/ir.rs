//! The intermediate representation the evaluator runs.
//!
//! The checker lowers a syntax tree to a [`Program`]: lists of nodes that
//! refer to each other by [`NodeId`]. By then every operation has been
//! resolved to the types it works on, and every conversion between types is
//! an explicit node, so the evaluator never decides what an operator means.
//! A program holds no syntax tree, only spans into the source, so it can be
//! shared between threads.
//!
//! # Fragments and globals
//!
//! A program is made of [`Fragment`]s: each has its own nodes and bodies,
//! numbered from zero, so that each can be made apart from the others, and
//! its own root body, whose slots are its top-level declarations. Code in
//! one fragment reads a declaration of another through a global,
//! [`NodeKind::Global`]: a slot of another fragment's root body, which the
//! program's table of globals names. One fragment is the entry, whose root
//! node is the program's value.
//!
//! An evaluation runs a fragment's root body at most once, the first time
//! code reads one of its globals, and keeps the lazy value of each of its
//! globals until it ends: so each global is computed at most once, and
//! shared by everything that reads it. A global is read through the table,
//! never captured, so the lazy values of different fragments do not refer
//! to each other except through values computed from them.
//!
//! The tables of conversions and of type declarations are the program's,
//! shared by its fragments: types and objects converted to them are values,
//! which code in any fragment can be given. A fragment built apart, with
//! tables of its own, is renumbered into the program's when it is linked:
//! see [`Fragment::retabled`].
//!
//! # Bodies and runs
//!
//! A fragment's code is divided into [`Body`]s: its root is one, so is the
//! body of each loop, which runs once per iteration, and so is the body of
//! each function, which runs once per call. Each run of a body
//! has a slot for each of the body's bindings. Code reads a slot of the run
//! it is in, or of a run of a body around it, by counting how many bodies
//! out it is: see [`SlotRef`]. Every node belongs to one body.
//!
//! A body's code runs from its entry node, the program's root, a loop's
//! control or a function's result, and from its slots' initializers. For each of these, the
//! program lists the slots it can read, its captures: those its nodes load,
//! or put in an object or list, and those a loop in it gives its body or
//! its body reads from outside. A run of code holds only those slots' lazy
//! values, so a slot nothing can read any more is freed, and a loop's
//! iterations do not keep each other alive.
//!
//! # Functions
//!
//! A function's value captures the slots its body reads from around it.
//! A reference to a function, including one from its own body or another
//! function's, makes the value anew from the slots of the code it is in.
//! So a function never captures itself, and functions that call each other
//! read what each of them needs: the slots a body reads are found by
//! repeating the search until nothing more is found.
//!
//! A lambda that the checker checks at each call has a body for each set of
//! types it is called with, its instances, and one that stands for it,
//! which never runs. Its value captures what any instance reads, and a call
//! runs the instance for its types with those captures: see
//! [`NodeKind::Specialize`].
//!
//! # Failure
//!
//! A `try`'s body, and its `catch`, are bodies of their own, each run once
//! when the `try` is first needed: so the values a `try`'s body makes are
//! made while it runs, and a failure in them is its to catch. See
//! [`NodeKind::Try`].
//!
//! The checker marks each node whose value, computed in full, can fail:
//! see [`ProgramBuilder::set_fails`]. A `try` computes the parts of its
//! result that can fail before it chooses a side, and leaves the rest
//! lazy.

mod inspect_types;
mod signatures;

pub use signatures::{Explanation, Signature};

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use gcsl2_diagnostics::Span;

use crate::error::Sequence;
use crate::key::{Key, KeyFilter};
use crate::value::{Mark, MarkId, Shape, Value};

/// Identifies a node in a [`Fragment`], or, while a program is built, in
/// the [`ProgramBuilder`].
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct NodeId(u32);

/// Identifies a [`Body`] in a [`Fragment`], or, while a program is built,
/// in the [`ProgramBuilder`].
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct BodyId(u32);

impl BodyId {
    /// A fragment's root body, whose slots are its top-level declarations:
    /// in a builder, the first fragment's.
    pub const ROOT: BodyId = BodyId(0);

    /// The body at `index` among a fragment's bodies.
    pub(crate) fn new(index: usize) -> Self {
        Self(u32::try_from(index).expect("fewer than 2 ** 32 bodies"))
    }

    /// Its position among the bodies, which are numbered in the order they
    /// are begun.
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

/// Identifies a [`Fragment`] of a [`Program`].
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct FragmentId(u32);

impl FragmentId {
    /// The fragment at `index` among a program's.
    pub(crate) fn new(index: usize) -> Self {
        Self(u32::try_from(index).expect("fewer than 2 ** 32 fragments"))
    }

    /// Its position among the program's fragments.
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

/// Identifies a global of a [`Program`]: a slot of a fragment's root body,
/// which code in other fragments reads. See [`NodeKind::Global`].
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct GlobalId(u32);

impl GlobalId {
    /// Its position in the program's table of globals.
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

/// Identifies an operation in a [`Program`]'s table of operations: see
/// [`Operation`].
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct OpId(u32);

impl OpId {
    /// The operation at `index` in a program's table of operations.
    pub(crate) fn new(index: usize) -> Self {
        Self(u32::try_from(index).expect("fewer than 2 ** 32 operations"))
    }

    /// Its position in the program's table of operations.
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

/// An operation: an `extern fn`, a definition whose body the host
/// provides. Its body in the program is a [`NodeKind::Operation`] that
/// reads the body's inputs, so it is called, passed and stored as any
/// function is; what it says here is what a host's binding is checked
/// against, when a program is loaded and at each answer.
///
/// Types are as they are declared, each type parameter `Any`.
#[derive(Clone, Debug)]
pub struct Operation {
    /// Its name, as a host binds it: the module that declares it, a
    /// colon, and its dotted name there, as in `"io:Handle.write"`.
    pub name: Arc<str>,
    /// Whether it is ordered, written with `->`: an ordered call is issued
    /// where evaluation reaches it, and an unordered one when its result is
    /// first needed.
    pub ordered: bool,
    /// The types of its parameters, in order, a method's `this` first.
    pub params: Vec<crate::types::RtType>,
    /// The names of its parameters, as declared, in the same order: `this`
    /// for a method's receiver. Only what a host is told about a call: a
    /// value's identity does not depend on them.
    pub param_names: Vec<Arc<str>>,
    /// The type of its result.
    pub result: crate::types::RtType,
    /// The members of `Error` it can throw, as written with `throws`: none
    /// if it cannot throw.
    pub throws: Vec<crate::types::RtType>,
}

impl Operation {
    /// The operation, with its types' declarations numbered as `types`
    /// gives: see [`Fragment::retabled`].
    pub fn retabled(&self, types: &[u32]) -> Operation {
        Operation {
            name: self.name.clone(),
            ordered: self.ordered,
            params: self.params.iter().map(|ty| ty.retabled(types)).collect(),
            param_names: self.param_names.clone(),
            result: self.result.retabled(types),
            throws: self.throws.iter().map(|ty| ty.retabled(types)).collect(),
        }
    }
}

/// A global: the slot of a fragment's root body that holds its value.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Global {
    /// The fragment.
    pub fragment: FragmentId,
    /// The slot of its root body.
    pub slot: Slot,
}

/// Identifies a slot of a [`Body`]: where the value of a binding, or of one
/// assignment to it, is kept while a run of the body lasts.
///
/// Every slot holds a value that is computed when it is first needed, by
/// its initializer, and at most once. Assigning to a mutable binding does
/// not change a slot; it gives the binding a new one. A body's first slots
/// can be inputs instead, which have no initializer: whatever runs the body
/// gives them their values, as a loop gives each iteration its item.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct Slot(u32);

impl Slot {
    pub(crate) fn new(index: usize) -> Self {
        Self(u32::try_from(index).expect("too many slots"))
    }

    pub(crate) fn index(self) -> usize {
        self.0 as usize
    }
}

/// A slot as code refers to it: a slot of the body `up` bodies out from the
/// one the code is in, which is its own body when `up` is zero.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct SlotRef {
    /// How many bodies out.
    pub up: u32,
    /// The slot in that body.
    pub slot: Slot,
}

impl SlotRef {
    /// `slot`, of the body the code is in.
    pub fn local(slot: Slot) -> Self {
        Self { up: 0, slot }
    }
}

/// A definition written with a kind at the top level of a loaded unit.
/// Its closure and the metadata on its body are read only on request.
#[derive(Clone, Debug)]
pub struct ListedDefinition {
    /// The global of the definition's entry closure.
    pub global: GlobalId,
    /// The file declaring it, if it belongs to a directory. A standalone
    /// script in the same path does not add to a directory's declarations.
    pub directory_file: Option<gcsl2_diagnostics::FileId>,
    /// Whether it belongs to the unit of the file the host loaded.
    pub in_entry: bool,
    /// The qualified name of the defkind, as `runner:test`.
    pub kind_key: Arc<str>,
    /// The name of the defkind, without a keyed kind's member.
    pub kind_name: Arc<str>,
    /// The enum member of a keyed kind.
    pub member: Option<crate::types::RtType>,
    /// The entry's callable type at the host boundary.
    pub ty: crate::types::RtType,
}

/// The properties put on a definition, as `#[timeout(30)]` puts one: what
/// tools and hosts read without running the program. They are not part of
/// any body's identity.
#[derive(Debug)]
pub struct DefinitionProperties {
    /// Each property's key, as `lib:timeout`, and whether it is
    /// `repeated`, in the order `values` gives them.
    pub keys: Box<[(Arc<str>, bool)]>,
    /// Where each property was declared, in the same order as `keys`.
    pub declarations: Box<[Span]>,
    /// A body of the definition's fragment, of no inputs, that reads
    /// nothing around it, whose entry gives a list of the properties'
    /// values, in the order of `keys`: each the object of its arguments,
    /// converted to its parameters' types, or for a repeated one a list of
    /// them, in the order they are written. It needs no host, so it is
    /// computed when it is first asked for.
    pub values: BodyId,
}

/// A body of code: its slots, of which the first `inputs` are inputs, and
/// the initializer of each other slot, with the slots each part of its code
/// can read.
#[derive(Clone, Debug, Default)]
pub struct Body {
    inputs: u32,
    definition: Option<Span>,
    initializers: Vec<NodeId>,
    /// The node a function's body gives its result from; see
    /// [`ProgramBuilder::set_entry`].
    entry_node: Option<NodeId>,
    /// For each input that can be left out, the slot whose value it takes
    /// then, as a parameter with a default does.
    defaults: Vec<(u32, Slot)>,
    /// Whether the body is a function in an object, whose first input is
    /// the object it is called on.
    method: bool,
    /// The bundled prelude's iterator pull helper. Kept on the body so
    /// it follows the code when fragments are linked into another program.
    iterator_pull: bool,
    /// The bundled iterable library's private recursive text join.
    pub(crate) joined: bool,
    /// Whether the body is a lambda that changes its caller's bindings,
    /// whose last input is their values and whose entry gives an object
    /// of its result and their new values.
    stateful: bool,
    /// For a function's body, how the function is called.
    shape: Option<Arc<CallShape>>,
    /// Positional parameters and, for a known signature, the result.
    /// Keep these together so a callable needs at most one allocation.
    host_types: Box<[crate::types::RtType]>,
    has_host_result: bool,
    /// At least one parameter depends on an unknown type. A host call
    /// needs a concrete instantiation before supplying those arguments.
    needs_instance: bool,
    /// At least one parameter depends on a type variable, so its body
    /// cannot finish converting every argument on its own.
    pub(crate) generic_inputs: bool,
    /// How each argument a host supplies is converted to its parameter's
    /// type, as a call written in GCSL converts it, in the order of
    /// `host_params`.
    host_coercions: Vec<Option<Arc<Coercion>>>,
    /// For an instance of a lambda checked at each call, the body that
    /// stands for the lambda, whose captures it shares.
    instance_of: Option<BodyId>,
    /// For a body that stands for a lambda checked at each call, its
    /// instances.
    instances: Vec<BodyId>,
    /// The slots each initializer can read, in order, sorted. Filled in by
    /// [`ProgramBuilder::finish`].
    captures: Vec<Box<[SlotRef]>>,
    /// The slots the entry node can read, sorted.
    entry: Box<[SlotRef]>,
    /// The slots of the bodies around this one that its code can read, as
    /// the code of the body around it refers to them, sorted.
    outer: Box<[SlotRef]>,
    /// Whether each initializer's value, computed in full, can fail, in
    /// order. Filled in by [`ProgramBuilder::finish`].
    fails: Vec<bool>,
    /// Whether what is given for each input can fail, as far as the
    /// checker knows, while the program is built.
    input_fails: Vec<bool>,
    /// The initializers, by their place in `initializers`, whose slots are
    /// ordered steps, sorted. Filled in by [`ProgramBuilder::finish`].
    steps: Box<[u32]>,
}

impl Body {
    /// The positional parameter types used for host calls.
    pub fn host_params(&self) -> &[crate::types::RtType] {
        &self.host_types[..self.host_types.len() - usize::from(self.has_host_result)]
    }

    pub(crate) fn host_result(&self) -> Option<&crate::types::RtType> {
        self.has_host_result
            .then(|| self.host_types.last().expect("the result was recorded"))
    }

    pub(crate) fn needs_instance(&self) -> bool {
        self.needs_instance
    }

    /// How each argument a host supplies is converted, as
    /// [`Body::host_params`] lists them.
    pub fn host_coercions(&self) -> &[Option<Arc<Coercion>>] {
        &self.host_coercions
    }

    /// The name of the definition with this body, if it has one.
    pub fn definition(&self) -> Option<Span> {
        self.definition
    }

    /// How many slots a run of the body has.
    pub fn slot_count(&self) -> usize {
        self.inputs as usize + self.initializers.len()
    }

    /// How many of its slots are inputs.
    pub fn input_count(&self) -> usize {
        self.inputs as usize
    }

    /// The node that computes `slot`'s value, unless it is an input.
    pub fn initializer(&self, slot: Slot) -> Option<NodeId> {
        let index = slot.index().checked_sub(self.inputs as usize)?;
        Some(self.initializers[index])
    }

    /// The slots `slot`'s initializer can read, sorted; empty for an
    /// input. Slots of this body are always earlier than `slot`.
    pub fn captures(&self, slot: Slot) -> &[SlotRef] {
        match slot.index().checked_sub(self.inputs as usize) {
            Some(index) => &self.captures[index],
            None => &[],
        }
    }

    /// Whether `slot`'s value, computed in full, can fail. An input's is
    /// its own to say.
    pub fn slot_fails(&self, slot: Slot) -> bool {
        match slot.index().checked_sub(self.inputs as usize) {
            Some(index) => self.fails.get(index).copied().unwrap_or(true),
            None => false,
        }
    }

    /// Whether `slot` is an ordered step: its value comes from code that
    /// runs something ordered, so two runs of the same code with the same
    /// inputs can give different values. An input is not.
    pub fn is_step(&self, slot: Slot) -> bool {
        slot.index()
            .checked_sub(self.inputs as usize)
            .and_then(|index| u32::try_from(index).ok())
            .is_some_and(|index| self.steps.binary_search(&index).is_ok())
    }

    /// The slots the body's entry node can read, sorted: the program's
    /// root for the root body, and a loop's control for a loop's body.
    pub fn entry_captures(&self) -> &[SlotRef] {
        &self.entry
    }

    /// The slots of the bodies around this one that its code can read, as
    /// code in the body around it refers to them, sorted. A run of the
    /// body is given their values when it starts.
    pub fn outer_captures(&self) -> &[SlotRef] {
        &self.outer
    }

    /// The node a function's body gives its result from.
    pub fn entry_node(&self) -> Option<NodeId> {
        self.entry_node
    }

    /// The slot whose value input `input` takes if it is left out.
    pub fn default_for(&self, input: usize) -> Option<Slot> {
        self.defaults
            .iter()
            .find(|(index, _)| *index as usize == input)
            .map(|(_, slot)| *slot)
    }

    /// Whether the body is a function in an object, whose first input is
    /// the object it is called on.
    pub fn is_method(&self) -> bool {
        self.method
    }

    pub(crate) fn is_iterator_pull(&self) -> bool {
        self.iterator_pull
    }

    /// Whether the body is a lambda that changes its caller's bindings:
    /// see [`NodeKind::CallInPlace`].
    pub fn is_stateful(&self) -> bool {
        self.stateful
    }

    /// For a function's body, how the function is called.
    pub fn shape(&self) -> Option<&CallShape> {
        self.shape.as_deref()
    }

    /// For an instance of a lambda checked at each call, the body that
    /// stands for the lambda.
    pub(crate) fn instance_of(&self) -> Option<BodyId> {
        self.instance_of
    }
}

/// Where a field of a new object comes from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FieldSource {
    /// A slot, of the run the object is made in or one around it.
    Slot(SlotRef),
    /// The field of the same name of spread `spread`, counting the
    /// object's spreads from zero. It is usually at index `field`.
    Spread {
        /// Which of the object's spreads.
        spread: u32,
        /// Which of that spread's fields.
        field: u32,
    },
}

/// How to make an object.
#[derive(Clone, Debug)]
pub struct ObjectNode {
    /// The names of its fields.
    pub shape: Arc<Shape>,
    /// The objects it spreads, which are computed when it is made. Their
    /// fields are not: the new object shares them.
    pub spreads: Vec<NodeId>,
    /// Where each field comes from, in the shape's order.
    pub fields: Vec<FieldSource>,
    /// The keys computed while the program runs, which are computed in
    /// full when the object is made.
    pub keys: Box<[NodeId]>,
    /// The fields the checker cannot list, in order: see [`Dynamic`].
    pub dynamic: Vec<Dynamic>,
    /// Its definitions of kinds other than `fn`, by their kinded keys, as
    /// `test@boots`, each with where it comes from, if it holds any. They
    /// are not fields. Behind one pointer, with `keys` a slice, so that a
    /// node, which holds this, is no larger than before objects held them.
    pub definitions: Option<Box<Vec<HeldDefinition>>>,
}

/// A definition of a kind other than `fn` an object holds: its kinded key,
/// and where it comes from.
pub type HeldDefinition = (Arc<str>, DefinitionSource);

impl ObjectNode {
    /// Its definitions of kinds other than `fn`, by their kinded keys, each
    /// with where it comes from.
    pub fn definitions(&self) -> &[HeldDefinition] {
        self.definitions
            .as_deref()
            .map_or(&[], |definitions| definitions)
    }
}

/// Where a definition of a kind an object holds comes from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DefinitionSource {
    /// A slot, of the run the object is made in or one around it.
    Slot(SlotRef),
    /// The definition of the same key of one of the object's spreads,
    /// counting from zero.
    Spread(u32),
}

/// Fields of a new object that the checker cannot list. Each comes after
/// the first `before` fields of the object's shape, and those after it
/// come after it. A spread's fields replace any before them with the same
/// key; a field whose key is computed must not have a key another field
/// declared in the block has.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Dynamic {
    /// Every field of one of the object's spreads, as for a value of a
    /// type parameter.
    Spread {
        /// Which of the object's spreads.
        spread: u32,
        /// How many of the shape's fields come before.
        before: u32,
    },
    /// A field whose key is computed.
    Entry {
        /// Which of the object's keys.
        key: u32,
        /// Its value: a slot of the run the object is made in, or one
        /// around it.
        value: SlotRef,
        /// How many of the shape's fields come before.
        before: u32,
    },
}

/// Where an item of a new list comes from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ListSource {
    /// One item: a slot, of the run the list is made in or one around
    /// it.
    Slot(SlotRef),
    /// Every item of one of the list's spreads, counting them from zero.
    Spread(u32),
}

/// How to make a list.
#[derive(Clone, Debug)]
pub struct ListNode {
    /// The lists it spreads, which are computed when it is made. Their
    /// items are not: the new list shares them.
    pub spreads: Vec<NodeId>,
    /// Where its items come from, in order.
    pub items: Vec<ListSource>,
}

/// What `+` joins.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum JoinKind {
    /// Two strings.
    String,
    /// Two lists, whose items the new list shares.
    List,
}

/// What `in` looks in.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ContainsKind {
    /// A list, for an item equal to the value.
    Item,
    /// A string, for the value as a substring.
    Substring,
    /// An object, for a field named by the value.
    Key,
}

/// What an object made of pairs does with a key it meets twice: see
/// [`NodeKind::Gather`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum GatherMode {
    /// Throws `Error::DuplicateKey`.
    Distinct,
    /// The later pair replaces the earlier one, key and value, in its place.
    Replace,
    /// Each key holds the list of its pairs' values, in order, under the
    /// first pair's key.
    Group,
}

/// How equality compares the values of the types that say what they are
/// compared by, with an `impl` of `Equatable`: two values that carry one
/// such type's mark are compared by what `project` gives for each, their
/// `equalBy()`, rather than by their payloads.
#[derive(Clone, Debug)]
pub struct EqualBy {
    /// A function that gives a value's `equalBy()`.
    pub project: NodeId,
    /// The tests a value passes if it carries the mark of such a type.
    pub tests: Arc<[TypeTest]>,
}

/// What a loop iterates, and so what each iteration of its body is given
/// first among its inputs.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Iterate {
    /// Nothing: a `while` loop, whose iterations are given nothing.
    Nothing,
    /// The items of a list: each iteration is given the item, after its
    /// position if `positions` is set.
    List {
        /// Whether the position comes first.
        positions: bool,
    },
    /// The integers of a range, each given alone.
    Range,
    /// The characters of a string, each given alone as a string.
    String,
    /// The fields of an object: each iteration is given the field's name,
    /// then its value.
    Object {
        /// Whether a value can be a function in the object, given bound to
        /// it, as a read gives it: whether the fields' type can hold one.
        bind: bool,
    },
    /// The items of an iterator, each pulled by calling the loop's `pull`
    /// function with what is left, which gives the item and the rest, or
    /// `none`: each iteration is given the item, after its position if
    /// `positions` is set. An iterator that is a list, a range or a string
    /// is iterated as one, at its start.
    Pull {
        /// Whether the position comes first.
        positions: bool,
    },
    /// The items of a stream, each pulled by calling the loop's `pull`
    /// function, an ordered one, with the stream, which gives the item, or
    /// `none` at its end: each iteration is given the item.
    Stream,
}

impl Iterate {
    /// How many inputs each iteration is given for its item.
    pub fn inputs(self) -> usize {
        match self {
            Iterate::Nothing => 0,
            Iterate::List { positions: false }
            | Iterate::Range
            | Iterate::String
            | Iterate::Pull { positions: false }
            | Iterate::Stream => 1,
            Iterate::List { positions: true }
            | Iterate::Object { .. }
            | Iterate::Pull { positions: true } => 2,
        }
    }

    /// Whether each item is pulled by calling a function.
    pub fn pulls(self) -> bool {
        matches!(self, Iterate::Pull { .. } | Iterate::Stream)
    }
}

/// How an iteration of a loop ends.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ExitKind {
    /// It finishes: the loop goes on, and collects the body's value if it
    /// collects.
    Next,
    /// It skips, as `continue` does: the loop goes on without collecting.
    Skip,
    /// It stops the loop, as `break` does.
    Stop,
    /// It stops the loop and returns from the callable around it, as
    /// `return` does: its value is the one returned.
    Return,
}

/// One way an iteration of a loop can end.
#[derive(Clone, Debug)]
pub struct Exit {
    /// What the loop does next.
    pub kind: ExitKind,
    /// The slots of the body that hold the carried bindings' values when
    /// the iteration ends this way, in order.
    pub carried: Vec<Slot>,
    /// The slot of the body that holds the value the loop collects, if it
    /// collects one on this exit.
    pub value: Option<Slot>,
}

/// How to run a loop.
///
/// Each iteration is a run of the loop's body, with slots of its own,
/// whose inputs are the item, if the loop iterates something, then the values of the
/// carried bindings: the bindings from outside the loop that it changes.
/// The first iteration is given their values from before the loop, and
/// each later one those the iteration before it ended with. The body's
/// `control` node decides how the iteration ends, by giving the index of
/// one of its `exits`; it computes only what that decision needs, so the
/// rest of the body stays lazy.
///
/// The loop's value is an object whose fields are the carried bindings'
/// values when it stopped, in order, then the list of values it collected
/// if it collects, then, if it can return, whether it returned and the
/// value it returned, or `none`.
#[derive(Clone, Debug)]
pub struct LoopNode {
    /// What it iterates.
    pub iterate: Iterate,
    /// The value it iterates, unless it iterates nothing.
    pub iterable: Option<NodeId>,
    /// The function that pulls each item, if it pulls them: see
    /// [`Iterate::Pull`] and [`Iterate::Stream`].
    pub pull: Option<NodeId>,
    /// The body run for each iteration.
    pub body: BodyId,
    /// The carried bindings' values before the loop: slots of the run
    /// the loop runs in or one around it.
    pub initial: Vec<SlotRef>,
    /// A node of the body that gives the index of the exit an iteration
    /// takes.
    pub control: NodeId,
    /// The ways an iteration can end.
    pub exits: Vec<Exit>,
    /// Whether it collects values into a list.
    pub collect: bool,
    /// Whether an exit can return from the callable around it.
    pub returns: bool,
    /// For a loop over an object, the keys it takes: an object can have
    /// fields its type does not list, whose values could be of any type.
    pub keys: Option<Arc<KeyFilter>>,
}

/// How to report a condition that does not hold, as `assert` does.
///
/// Its operands are strings: the message written for the condition, if
/// there is one, then the debug form of each part in order. The report
/// says the condition, then each part's text and value, leaving out a part
/// whose text is its value, as a literal's is. When the condition compares
/// its first two parts for equality, and their values are long, it shows
/// where they differ.
#[derive(Clone, Debug)]
pub struct ReportNode {
    /// The condition, as written.
    pub condition: Arc<str>,
    /// Each part, as written.
    pub texts: Vec<Arc<str>>,
    /// The debug forms of the parts' values, in order.
    pub shown: Vec<NodeId>,
    /// Whether the condition compares the first two parts for equality.
    pub compares: bool,
    /// The message written for the condition, if there is one.
    pub message: Option<NodeId>,
}

/// How to run a `try`.
///
/// Its body is run, with no inputs, when the `try`'s value is first
/// needed. The values the run makes are made in the `try`, and a failure
/// in any of them, however late it is computed, is the `try`'s to catch
/// while it runs. Once the body gives its value, the
/// `try` computes the parts of the value it made that can fail. Then it
/// gives the value, or, if any of that failed, its `catch`'s.
#[derive(Clone, Debug)]
pub struct TryNode {
    /// The body tried.
    pub body: BodyId,
    /// The `catch`: a body whose one input is the error, run in the
    /// context the `try` was in. Without one, the `try` gives the error
    /// itself.
    pub catch: Option<BodyId>,
}

/// A node: what it computes and where it came from.
#[derive(Clone, Debug)]
pub struct Node {
    /// What the node computes.
    pub kind: NodeKind,
    /// The source it came from.
    pub span: Span,
}

/// The kinds of number an operation works on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NumKind {
    /// Integers.
    Int,
    /// Floats.
    Float,
}

/// An arithmetic operation.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[allow(missing_docs, reason = "each operation is named for what it does")]
pub enum ArithOp {
    Add,
    Sub,
    Mul,
    /// True division, which always gives a float; on integers, the exact
    /// quotient correctly rounded.
    Div,
    FloorDiv,
    Rem,
    Pow,
}

/// A comparison.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[allow(missing_docs, reason = "each comparison is named for what it does")]
pub enum CmpOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

/// The kinds of value a comparison compares. Mixed comparisons of an
/// integer and a float are exact, with neither converted.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[allow(missing_docs, reason = "each kind is named for its operands")]
pub enum CmpKind {
    Int,
    Float,
    IntFloat,
    FloatInt,
    /// Numbers of either kind, as for a value of type `Int | Float`, told
    /// apart while the program runs and compared exactly.
    Number,
    /// Booleans, for `==` and `!=` only.
    Bool,
    /// Strings, by their code points.
    String,
    /// Any two values, for `==` and `!=` only, by their contents. An
    /// integer and a float compare by their values; values of different
    /// kinds are never equal.
    Deep,
}

/// A test of what kind a value is.
#[derive(Clone, Debug)]
#[allow(missing_docs, reason = "each test is named for the values it passes")]
pub enum TypeTest {
    Int,
    Float,
    Bool,
    String,
    None,
    List,
    Range,
    Bytes,
    Object,
    /// A callable that can be called as this shape says: see
    /// [`CallShape::fits`].
    Callable(Arc<CallShape>),
    /// A callable of any shape.
    AnyCallable,
    /// One value: an integer, a string or a boolean, without a mark.
    Literal(Value),
    /// A value of the distinct type or the enum's member that carries this
    /// mark.
    Mark(MarkId),
    /// A value of any member of the enum declared with this number.
    Family(u64),
    /// A type that fits inside this one.
    Type(Arc<crate::types::RtType>),
    /// This type.
    Exact(Arc<crate::types::RtType>),
}

/// How a callable is called, as far as a test of its type can tell while
/// the program runs: its parameters and whether it is ordered, but not
/// their types or its result's.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct CallShape {
    /// Its parameters, in order.
    pub params: Vec<ParamShape>,
    /// Whether it is ordered.
    pub ordered: bool,
}

/// How a parameter is given its argument.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ParamShape {
    /// Whether it has a default, and so can be left out.
    pub default: bool,
    /// Whether it is `...rest`.
    pub rest: bool,
    /// Whether it is a callable that can be stored.
    pub escaping: bool,
    /// Whether it is a callable that can only be called, which takes a
    /// state as well: see [`NodeKind::CallInPlace`].
    pub call_only: bool,
}

impl CallShape {
    /// Whether a callable of this shape can be called as one of shape
    /// `other` is: it is unordered if `other` is, it has a parameter for
    /// each of `other`'s, given the same way, and any more it has can be
    /// left out.
    /// This is the checker's rule for whether one callable type fits
    /// another, without the types.
    pub fn fits(&self, other: &CallShape) -> bool {
        if self.ordered && !other.ordered {
            return false;
        }
        if self.params.len() < other.params.len() {
            return false;
        }
        self.params
            .iter()
            .enumerate()
            .all(|(index, mine)| match other.params.get(index) {
                Some(theirs) => {
                    mine.rest == theirs.rest
                        && mine.escaping == theirs.escaping
                        // A call-only argument supplies state. In the other
                        // direction the pattern may be Never, which tests
                        // arity without ever supplying a value. Full type
                        // comparisons check that exception separately.
                        && (!theirs.call_only || mine.call_only)
                        && (!theirs.default || mine.default)
                        // Only the first default still accepts a positional
                        // argument. Later defaults cannot fill a required
                        // position in the other callable's shape.
                        && (index == 0 || theirs.default || !mine.default)
                }
                None => mine.default && !mine.call_only,
            })
    }
}

/// Conversions for the visible arguments of a specialized callable, in
/// parameter order. The receiver and any call-only state are separate.
pub type InputConversions = Arc<[Option<Arc<Coercion>>]>;

/// How a value is converted to a type it fits, so that it has exactly that
/// type: an integer becomes a float where a float is expected, and an
/// object loses the fields the type does not list. A conversion is driven
/// by the type alone, so it can be applied to any value the checker lets
/// through; a value it does not apply to is left as it is.
///
/// What is converted shares what it can with the original: a new object
/// holds the original's lazy values, and a field or item that needs
/// converting itself is converted only when it is first needed.
#[derive(Clone, Debug)]
pub enum Coercion {
    /// An integer to the nearest float.
    Float,
    /// An object to one with exactly these fields, found by key, each
    /// converted if it says, and those of its other fields that `rests`
    /// keeps.
    Object {
        /// The new object's shape.
        shape: Arc<Shape>,
        /// How each field is converted, in the shape's order.
        fields: Vec<Option<Arc<Coercion>>>,
        /// The other fields kept, for a type that gives other fields a
        /// type: a field is kept by the first that takes its key.
        rests: Vec<KeptRest>,
    },
    /// Each item of a list.
    List(Arc<Coercion>),
    /// The items of a list of known length, each converted if it says.
    Tuple(Vec<Option<Arc<Coercion>>>),
    /// A function in an object, as a field of an object that is converted:
    /// bound to the object it is converted from, so that it reads that
    /// object's fields, which the new object may lack.
    Method,
    /// A callable given a different parameter type. Keep the conversions
    /// of the original instance if the body alone does not know them.
    Arguments(InputConversions),
    /// One of several, chosen by the value: `Float` for an integer; for a
    /// list, a `Tuple` of its length, otherwise a `List`; for an object, the
    /// `Object` with the most fields that the object has every one of.
    Union(Vec<Coercion>),
    /// A union of closed source records whose key sets are distinct.
    /// Each matching source shape has its own conversion, possibly a
    /// no-op. Fall back to the ordinary union plan for other shapes.
    ByShape {
        /// The source keys and plan, in source type order.
        choices: Vec<(Arc<Shape>, Option<Arc<Coercion>>)>,
        /// The ordinary conversion from the whole union.
        fallback: Option<Arc<Coercion>>,
    },
    /// The conversion numbered `u32` in the program's table, for a type
    /// that refers to itself, whose conversion does too: see
    /// [`ProgramBuilder::reserve_coercion`].
    Recursive(u32),
    /// A record projected to a union. The caller can use more precise
    /// field types than the receiving body. Both identify the same
    /// destination by its entry in the conversion table.
    Projected {
        /// The union's index after linking.
        index: u32,
        /// The destination type, for portable code identity.
        target: Arc<crate::types::RtType>,
        /// The conversion chosen from the available source types.
        plan: Arc<Coercion>,
    },
    /// An object, keeping every field it has, with those named here
    /// converted: for a type that holds every field of a type parameter's
    /// value, which the checker cannot list.
    Keep(Vec<(Arc<str>, Arc<Coercion>)>),
    /// A value of a distinct type or an enum's member, given a type that
    /// keeps no mark for it, as its payload's: its payload, unmarked, then
    /// converted, if it says how.
    Plain(Option<Arc<Coercion>>),
    /// A union that accepts some distinct types or enum members unchanged.
    /// Check their marks before selecting a conversion by the payload.
    UnlessMarked {
        /// The accepted marks or enum families.
        tests: Arc<[TypeTest]>,
        /// The conversion for any other value.
        otherwise: Arc<Coercion>,
    },
}

/// Which of an object's other fields a conversion keeps, and how: those
/// whose keys pass `keys`, and `within` too, if it is given.
#[derive(Clone, Debug)]
pub struct KeptRest {
    /// The keys it takes: those that pass any of these tests, or every key
    /// if there are none.
    pub keys: Option<Vec<TypeTest>>,
    /// Tests a key must also pass, if any: those of the type the value had,
    /// which says which of its fields are known.
    pub within: Option<Vec<TypeTest>>,
    /// How the fields' values are converted.
    pub coercion: Option<Arc<Coercion>>,
}

/// How an arm of a `match` decides whether it takes a value.
#[derive(Clone, Debug)]
pub enum ArmTest {
    /// It takes every value.
    Any,
    /// It takes a value that passes any of these tests of its kind.
    Kind(Vec<TypeTest>),
    /// It takes a value for which guard `u32` of the match gives `true`.
    /// A guard is a boolean node that reads the scrutinee, as the checker
    /// arranges, and looks inside it: at an object's fields or a list's
    /// items.
    Guard(u32),
}

/// What a node computes.
#[derive(Clone, Debug)]
pub enum NodeKind {
    /// A constant.
    Const(Value),
    /// The negation of a number: of the kind it names, or, for a value of
    /// type `Int | Float`, whichever it is.
    Neg(NumKind, NodeId),
    /// An integer converted to the nearest float.
    IntToFloat(NodeId),
    /// An object of the fields a block's spread of a value adds: an
    /// object's own, none for `none`, and, for a list of objects, each
    /// item's in turn, a later one replacing an earlier one's field of the
    /// same key. The list's items are computed, and their fields are not.
    SpreadItems(NodeId),
    /// Arithmetic on two numbers of one kind.
    Arith(ArithOp, NumKind, NodeId, NodeId),
    /// A comparison.
    Compare(CmpOp, CmpKind, NodeId, NodeId),
    /// A chain of comparisons, as in `0 <= i < n`: each operand compared
    /// with the next. It is true if every comparison is. Each operand is
    /// computed once, in order, and none after the first false comparison.
    /// There is one more operand than comparisons, and at least three.
    Chain(Vec<NodeId>, Vec<(CmpOp, CmpKind)>),
    /// The negation of a boolean.
    Not(NodeId),
    /// `true` if both booleans are. The second is only computed if the
    /// first is `true`.
    And(NodeId, NodeId),
    /// `true` if either boolean is. The second is only computed if the
    /// first is `false`.
    Or(NodeId, NodeId),
    /// The value in a slot, computed if it has not been.
    Load(SlotRef),
    /// The value of a global, a declaration of another fragment, computed
    /// if it has not been: see [the module documentation](self).
    Global(GlobalId),
    /// The function the node gives, bound to the object in the slot, if it
    /// is a function in an object that is not bound: a method declared in
    /// another fragment, which is read through a global, called on a value
    /// of this one.
    Bind(NodeId, SlotRef),
    /// The function the node gives, which a read through an object does
    /// not bind: a function of a directory read through an import, as
    /// `plain.boots` or what `export boots from plain` shares, which reads
    /// its own directory's fields wherever it is put, as one read through
    /// the directory's object does.
    KeepOwn(NodeId),
    /// A new object.
    Object(ObjectNode),
    /// The field at an index of an object, computed if it has not been.
    Field(NodeId, u32),
    /// A string made of text and the text of values: `texts[0]`, then the
    /// first value's text, then `texts[1]`, and so on. There is one more
    /// text than values, and each value is a string, a number or a boolean.
    Interpolate {
        /// The text around the values.
        texts: Vec<Arc<str>>,
        /// The values, in order.
        values: Vec<NodeId>,
    },
    /// Two strings or two lists joined.
    Join(JoinKind, NodeId, NodeId),
    /// A loop, run in full when its value is first needed.
    Loop(Box<LoopNode>),
    /// A new list.
    List(ListNode),
    /// A range from the first integer to the second, which it includes if
    /// `inclusive` is set. An end can be left out only in a slice.
    Range {
        /// The start, if there is one.
        start: Option<NodeId>,
        /// The end, if there is one.
        end: Option<NodeId>,
        /// Whether it includes its end.
        inclusive: bool,
    },
    /// The item or character of a list or string at an integer index,
    /// counting from the end if it is negative. A list's item is computed
    /// if it has not been.
    Index(Sequence, NodeId, NodeId),
    /// The items or characters of a list or string in a range.
    Slice(Sequence, NodeId, NodeId),
    /// A list, if it has `count` items, or at least that many if `rest` is
    /// set; otherwise a failure, as a list pattern needs.
    CheckLength {
        /// The list.
        list: NodeId,
        /// How many items it must have.
        count: usize,
        /// Whether it may have more.
        rest: bool,
    },
    /// Whether the second value holds the first, or does not if `negate`
    /// is set.
    Contains {
        /// How to look.
        kind: ContainsKind,
        /// Whether the answer is negated, as for `not in`.
        negate: bool,
        /// What is looked for.
        needle: NodeId,
        /// What it is looked for in.
        haystack: NodeId,
        /// For an item looked for in a list, how values of types that say
        /// what they are compared by are compared, if any can be met.
        by: Option<Box<EqualBy>>,
        /// For a key looked for in an object, the keys it can find, as a
        /// read through a computed key finds them: those the object's type
        /// lists. `None` finds every key.
        keys: Option<Arc<KeyFilter>>,
    },
    /// Whether two values are equal, as `==` and `!=` compare them deeply,
    /// where values of types that say what they are compared by can be
    /// met: see [`EqualBy`].
    EqualBy {
        /// Whether the answer is negated, as for `!=`.
        negate: bool,
        /// The left operand.
        left: NodeId,
        /// The right operand.
        right: NodeId,
        /// How values of types that say what they are compared by are
        /// compared.
        by: Box<EqualBy>,
    },
    /// A value's debug form, where values of types with an `impl` of
    /// `Debug` of their own can be met: each such value, wherever it is in
    /// the value, is shown by what `by.project` gives for it, its own
    /// `debugString()`, and the rest as the language shows it.
    ShowBy {
        /// The value shown.
        value: NodeId,
        /// The function that gives such a value's form, and the tests a
        /// value passes if it carries the mark of such a type.
        by: Box<EqualBy>,
    },
    /// A key, computed in full, where values of types that say what they
    /// are compared by can be met: each such value in it is given what its
    /// `equalBy()` gives, by `by.project`, which the key is then encoded
    /// by, so that two keys are the same when `==` says they are.
    KeyBy {
        /// The key.
        value: NodeId,
        /// The function that gives a value's `equalBy()`, and the tests a
        /// value passes if it carries the mark of such a type.
        by: Box<EqualBy>,
    },
    /// An object made of a list of `[key, value]` pairs, each key computed
    /// in full as an object's are, as `mode` says.
    Gather {
        /// The list of pairs.
        pairs: NodeId,
        /// What a key met twice does.
        mode: GatherMode,
        /// How keys follow `Equatable`, where the program can meet values
        /// of types that say what they are compared by.
        by: Option<Box<EqualBy>>,
    },
    /// An object with only the fields `filter` takes, those its type lists,
    /// sharing their values, each function in it bound to the object it
    /// was taken from: the object itself, if it has no other.
    View {
        /// The object.
        object: NodeId,
        /// The keys kept.
        filter: Arc<KeyFilter>,
    },
    /// The value of the first branch if the condition is `true`, otherwise
    /// that of the second. Only the branch chosen is computed.
    If {
        /// A boolean.
        condition: NodeId,
        /// What to compute if it is `true`, then if it is `false`.
        branches: [NodeId; 2],
    },
    /// Whether a value passes any of the tests.
    Is(Vec<TypeTest>, NodeId),
    /// Whether a value carries no mark, or the outermost mark it carries
    /// passes any of the tests, each a [`TypeTest::Mark`] or a
    /// [`TypeTest::Family`]: whether the type it is of, rather than its
    /// payload's, is one the tests name.
    OutermostIs(Vec<TypeTest>, NodeId),
    /// The value of the first arm whose test the scrutinee passes. Only
    /// that arm is computed, and only the guards of the arms up to it. The
    /// checker guarantees that some arm takes every value.
    Match {
        /// The value matched.
        scrutinee: NodeId,
        /// How each arm decides whether it takes the value.
        tests: Vec<ArmTest>,
        /// What each arm computes.
        arms: Vec<NodeId>,
        /// The guards the tests refer to.
        guards: Vec<NodeId>,
    },
    /// The field named `name` of an object, computed if it has not been.
    /// The checker guarantees that the object has it. A field is found by
    /// name because objects of one type can hold their fields in
    /// different orders, as the members of a union do. `hint` is where the
    /// field usually is, which is looked at first.
    ///
    /// If `bind` is set, a function in an object that is read, and is not
    /// bound, is bound to the object it is read from.
    FieldNamed {
        /// The object.
        object: NodeId,
        /// The field's key: its name, or another key the checker knows.
        name: Key,
        /// Where the field usually is.
        hint: u32,
        /// Whether a function in an object read is bound to it.
        bind: bool,
    },
    /// An object's definition of a kind other than `fn`, by its kinded
    /// key, as `test@boots`, which the checker guarantees it has, bound to
    /// the object if it is a function in it.
    Definition {
        /// The object.
        object: NodeId,
        /// The definition's kinded key.
        key: Arc<str>,
    },
    /// The value of the field of an object whose key is computed while the
    /// program runs, or `none` if it has none. The key is computed in
    /// full. Only the keys the filter lets through are found: an object
    /// can have fields its type does not list, whose values could be of
    /// any type.
    Lookup {
        /// The object.
        object: NodeId,
        /// The key.
        key: NodeId,
        /// The keys that can be found.
        filter: Arc<KeyFilter>,
        /// Whether a key that is not found gives `none`, as `get(key)` does,
        /// rather than throwing `Error::KeyNotFound`, as `obj[key]` does.
        optional: bool,
    },
    /// A value converted to the type it is given; see [`Coercion`].
    Coerce(NodeId, Arc<Coercion>),
    /// A value of a distinct type or an enum's member, made from its
    /// payload.
    Mark(NodeId, Arc<Mark>),
    /// Whether the first value is of the second, a type: a test that
    /// computes what it needs of the value, however deep, as a test of a
    /// type known only while the program runs, or of one that refers to
    /// itself, does.
    TestType {
        /// The value.
        value: NodeId,
        /// The type.
        ty: NodeId,
        /// A type parameter can stand for a callable whose signature the
        /// checker could not compare. Require runtime evidence in that case.
        check_signatures: bool,
    },
    /// The union of two types.
    TypeUnion(NodeId, NodeId),
    /// The function `function` gives, a lambda checked at each call, with
    /// its body for one call's types of arguments: `body`, one of the
    /// lambda's instances. It keeps its captured values, which are those
    /// every instance reads: see [`ProgramBuilder::set_instance_of`].
    Specialize {
        /// The lambda.
        function: NodeId,
        /// The instance's body, a body of the fragment the lambda is made
        /// in, which need not be this node's: an instance is made where
        /// the lambda is.
        body: BodyId,
    },
    /// A function: the body `body`, with the slots its body reads from
    /// around it, which are those of the body `up` bodies out from this
    /// node's, as that body's code refers to them. If `this` is given, the
    /// function is bound to the object in that slot.
    Closure {
        /// The function's body.
        body: BodyId,
        /// How many bodies out the function's body was defined in.
        up: u32,
        /// The function's name.
        name: Arc<str>,
        /// The object it is bound to, if any.
        this: Option<SlotRef>,
    },
    /// A call of a callable given to a call-only parameter, which runs in
    /// place: it can change the bindings of the code that gave it. Their
    /// values are a state, which each such call takes and leaves. The
    /// call's value is an object of two fields: its result, then the state
    /// it leaves.
    ///
    /// A stateful lambda takes the state as its last input, and gives that
    /// object itself. Any other callable leaves the state as it was, and
    /// its result is a call run when it is first needed.
    CallInPlace {
        /// The callable.
        callee: NodeId,
        /// The arguments, as for [`NodeKind::Call`].
        args: Vec<Option<SlotRef>>,
        /// The state before the call.
        state: SlotRef,
    },
    /// A call of the function `callee` gives, with an argument for each of
    /// its parameters in order: a slot holding it, or `None` for one left
    /// out, whose default the function computes. Arguments are not
    /// computed by the call: the function computes those it needs.
    Call {
        /// The function.
        callee: NodeId,
        /// The arguments.
        args: Vec<Option<SlotRef>>,
    },
    /// Whether a list has `len` items.
    HasLength {
        /// The list.
        list: NodeId,
        /// How many items.
        len: usize,
    },
    /// A value that is never computed, such as that of a branch that
    /// always leaves its loop. The checker guarantees that nothing needs
    /// it.
    Unreachable,
    /// A primitive applied to its argument, computed as far as it needs.
    Builtin(crate::Builtin, NodeId),
    /// A primitive applied to two or more arguments.
    BuiltinMany(crate::Builtin, Box<[NodeId]>),
    /// A failure, raised when the node is evaluated.
    Fail(crate::error::ErrorKind),
    /// The value of a `try`: its body's value, computed when it is first
    /// needed, with the parts of it that can fail computed too, or, if
    /// anything the body runs fails, the error's: see [`TryNode`].
    Try(Box<TryNode>),
    /// The report of a condition that does not hold, as a string, made from
    /// the debug forms of its parts: see [`ReportNode`].
    Report(Box<ReportNode>),
    /// The value of the last node, once each node before it, a guard, has
    /// been computed, in order: a statement written for the check it
    /// makes, which runs before its block gives its value. There are at
    /// least two nodes.
    Guarded(Vec<NodeId>),
    /// Evaluate the branches on independent ordered lines. Each is a
    /// read of a fresh slot. Only named branches contribute fields.
    Parallel {
        /// Names in source order, or None for a standalone call.
        names: Vec<Option<Arc<str>>>,
        /// One slot read per branch.
        branches: Vec<NodeId>,
    },
    /// Register cleanup while evaluating the rest of this block.
    Defer {
        /// The continuation after registration.
        body: NodeId,
        /// Run on normal exit, early exit, or failure.
        cleanup: NodeId,
    },
    /// The normal edge out of a block within a shared control plan.
    EndDefers {
        /// Number of registrations in this block.
        count: usize,
        /// The continuation in the enclosing scope.
        next: NodeId,
    },
    /// A failure: the error the first node gives, a member of `Error`,
    /// computed in full, is thrown, with the error the second gives, if
    /// there is one, as its cause. An error that was caught keeps the
    /// trace it was first thrown with.
    Throw(NodeId, Option<NodeId>),
    /// An abort whose reason is computed in full.
    Abort(NodeId),
    /// An operation on a value that never comes: the operands are
    /// evaluated in order, and one of them never gives a value, because it
    /// fails or is in code that never runs. So this never gives one
    /// either. The checker makes it for an operation whose operand has the
    /// type `Never`.
    Diverge(Vec<NodeId>),
    /// A call of an operation, which the host answers: the entry of an
    /// `extern fn`'s body, given the body's inputs. The inputs are slots,
    /// not nodes, so that the operation is given them not computed, and
    /// computes only those its binding needs.
    ///
    /// Nothing evaluates it yet: see `docs/design/effects-and-requests.md`,
    /// step 4.
    Operation {
        /// The operation, in the program's table.
        op: OpId,
        /// Its arguments, in the order of its parameters: slots of the
        /// run the node is in, as a body's inputs are.
        inputs: Vec<SlotRef>,
    },
}

impl NodeKind {
    /// The inputs of this node in its own body. Ordinary operations
    /// evaluate them in this order. A lazy operation decides which to
    /// evaluate and when. For example, a `Match` lists all arms before
    /// its guards but tests the guards before evaluating the chosen arm.
    pub fn operands(&self) -> impl DoubleEndedIterator<Item = NodeId> + '_ {
        let extra: &[NodeId] = match self {
            NodeKind::Match { guards, .. } => guards,
            NodeKind::Object(object) => &object.keys,
            _ => &[],
        };
        let (first, second, rest): (_, _, &[NodeId]) = match self {
            NodeKind::Const(_)
            | NodeKind::Load(_)
            | NodeKind::Global(_)
            | NodeKind::Unreachable
            | NodeKind::Fail(_)
            | NodeKind::Try(_)
            | NodeKind::Closure { .. }
            | NodeKind::Operation { .. } => (None, None, &[]),
            NodeKind::Throw(error, cause) => (Some(*error), *cause, &[]),
            NodeKind::Call { callee, .. } | NodeKind::CallInPlace { callee, .. } => {
                (Some(*callee), None, &[])
            }
            NodeKind::If {
                condition,
                branches,
            } => (Some(*condition), None, branches),
            NodeKind::Match {
                scrutinee, arms, ..
            } => (Some(*scrutinee), None, arms),
            NodeKind::Neg(_, operand)
            | NodeKind::IntToFloat(operand)
            | NodeKind::SpreadItems(operand)
            | NodeKind::Builtin(_, operand)
            | NodeKind::Abort(operand)
            | NodeKind::EndDefers { next: operand, .. }
            | NodeKind::Not(operand)
            | NodeKind::Is(_, operand)
            | NodeKind::OutermostIs(_, operand)
            | NodeKind::CheckLength { list: operand, .. }
            | NodeKind::HasLength { list: operand, .. }
            | NodeKind::Coerce(operand, _)
            | NodeKind::Mark(operand, _)
            | NodeKind::Bind(operand, _)
            | NodeKind::KeepOwn(operand)
            | NodeKind::Specialize {
                function: operand, ..
            }
            | NodeKind::FieldNamed {
                object: operand, ..
            }
            | NodeKind::Definition {
                object: operand, ..
            }
            | NodeKind::Field(operand, _) => (Some(*operand), None, &[]),
            NodeKind::Object(object) => (None, None, &object.spreads),
            NodeKind::Lookup { object, key, .. } => (Some(*object), Some(*key), &[]),
            NodeKind::TestType { value, ty, .. } => (Some(*value), Some(*ty), &[]),
            NodeKind::TypeUnion(left, right) => (Some(*left), Some(*right), &[]),
            NodeKind::Arith(_, _, lhs, rhs)
            | NodeKind::Defer {
                body: lhs,
                cleanup: rhs,
            }
            | NodeKind::Compare(_, _, lhs, rhs)
            | NodeKind::And(lhs, rhs)
            | NodeKind::Or(lhs, rhs)
            | NodeKind::Join(_, lhs, rhs)
            | NodeKind::Index(_, lhs, rhs)
            | NodeKind::Slice(_, lhs, rhs)
            | NodeKind::Contains {
                needle: lhs,
                haystack: rhs,
                by: None,
                ..
            } => (Some(*lhs), Some(*rhs), &[]),
            NodeKind::Contains {
                needle: lhs,
                haystack: rhs,
                by: Some(by),
                ..
            }
            | NodeKind::EqualBy {
                left: lhs,
                right: rhs,
                by,
                ..
            } => (Some(*lhs), Some(*rhs), std::slice::from_ref(&by.project)),
            NodeKind::ShowBy { value, by } | NodeKind::KeyBy { value, by } => {
                (Some(*value), Some(by.project), &[])
            }
            NodeKind::Gather { pairs, by, .. } => {
                (Some(*pairs), by.as_ref().map(|by| by.project), &[])
            }
            NodeKind::View { object, .. } => (Some(*object), None, &[]),
            NodeKind::Range { start, end, .. } => (*start, *end, &[]),
            NodeKind::List(list) => (None, None, &list.spreads),
            NodeKind::Loop(node) => (node.iterable, node.pull, &[]),
            NodeKind::Chain(operands, _)
            | NodeKind::Diverge(operands)
            | NodeKind::Guarded(operands) => (None, None, operands),
            NodeKind::Parallel { branches, .. } => (None, None, branches),
            NodeKind::BuiltinMany(_, operands) => (None, None, operands),
            NodeKind::Report(report) => (None, report.message, &report.shown),
            NodeKind::Interpolate { values, .. } => (None, None, values),
        };
        first
            .into_iter()
            .chain(second)
            .chain(rest.iter().copied())
            .chain(extra.iter().copied())
    }

    /// Replaces each type declaration, conversion and operation this one
    /// refers to, by its place in a table, with the place `types`,
    /// `coercions` and `operations` give for it: see
    /// [`Fragment::retabled`].
    fn retable(&mut self, types: &[u32], coercions: &[u32], operations: &[u32]) {
        match self {
            NodeKind::Const(Value::Type(ty)) => *ty = Arc::new(ty.retabled(types)),
            NodeKind::Is(tests, _) | NodeKind::OutermostIs(tests, _) => {
                *tests = retabled_tests(tests, types);
            }
            NodeKind::Match { tests, .. } => {
                for test in tests {
                    if let ArmTest::Kind(kinds) = test {
                        *kinds = retabled_tests(kinds, types);
                    }
                }
            }
            NodeKind::Lookup { filter, .. } | NodeKind::View { filter, .. } => {
                retable_filter(filter, types);
            }
            NodeKind::Loop(looping) => {
                if let Some(keys) = &mut looping.keys {
                    retable_filter(keys, types);
                }
            }
            NodeKind::Contains { by, keys, .. } => {
                if let Some(by) = by {
                    by.tests = retabled_tests(&by.tests, types).into();
                }
                if let Some(keys) = keys {
                    retable_filter(keys, types);
                }
            }
            NodeKind::EqualBy { by, .. }
            | NodeKind::ShowBy { by, .. }
            | NodeKind::KeyBy { by, .. } => {
                by.tests = retabled_tests(&by.tests, types).into();
            }
            NodeKind::Gather { by, .. } => {
                if let Some(by) = by {
                    by.tests = retabled_tests(&by.tests, types).into();
                }
            }
            NodeKind::Coerce(_, coercion) => {
                *coercion = Arc::new(coercion.retabled(types, coercions));
            }
            NodeKind::Const(_)
            | NodeKind::Neg(..)
            | NodeKind::IntToFloat(_)
            | NodeKind::SpreadItems(_)
            | NodeKind::Arith(..)
            | NodeKind::Compare(..)
            | NodeKind::Chain(..)
            | NodeKind::Not(_)
            | NodeKind::And(..)
            | NodeKind::Or(..)
            | NodeKind::Load(_)
            | NodeKind::Global(_)
            | NodeKind::Bind(..)
            | NodeKind::KeepOwn(_)
            | NodeKind::Object(_)
            | NodeKind::Field(..)
            | NodeKind::Interpolate { .. }
            | NodeKind::Join(..)
            | NodeKind::List(_)
            | NodeKind::Range { .. }
            | NodeKind::Index(..)
            | NodeKind::Slice(..)
            | NodeKind::CheckLength { .. }
            | NodeKind::If { .. }
            | NodeKind::FieldNamed { .. }
            | NodeKind::Definition { .. }
            | NodeKind::Mark(..)
            | NodeKind::TestType { .. }
            | NodeKind::TypeUnion(..)
            | NodeKind::Specialize { .. }
            | NodeKind::Closure { .. }
            | NodeKind::CallInPlace { .. }
            | NodeKind::Call { .. }
            | NodeKind::HasLength { .. }
            | NodeKind::Unreachable
            | NodeKind::Builtin(..)
            | NodeKind::BuiltinMany(..)
            | NodeKind::Fail(_)
            | NodeKind::Try(_)
            | NodeKind::Report(_)
            | NodeKind::Guarded(_)
            | NodeKind::Parallel { .. }
            | NodeKind::Defer { .. }
            | NodeKind::EndDefers { .. }
            | NodeKind::Throw(..)
            | NodeKind::Abort(_)
            | NodeKind::Diverge(_) => {}
            // An operation is numbered in its builder's table: see
            // [`Part::operations`].
            NodeKind::Operation { op, .. } => *op = OpId::new(operations[op.index()] as usize),
        }
    }

    /// Replaces each node and body this one refers to with what `node` and
    /// `body` give for it. This includes all [operands](Self::operands)
    /// and references into other bodies, such as a loop's control node.
    fn renumber(&mut self, node: &impl Fn(NodeId) -> NodeId, body: &impl Fn(BodyId) -> BodyId) {
        let each = |nodes: &mut [NodeId]| {
            for id in nodes {
                *id = node(*id);
            }
        };
        match self {
            NodeKind::Const(_)
            | NodeKind::Load(_)
            | NodeKind::Global(_)
            | NodeKind::Unreachable
            | NodeKind::Fail(_)
            | NodeKind::Operation { .. } => {}
            NodeKind::Neg(_, a)
            | NodeKind::IntToFloat(a)
            | NodeKind::SpreadItems(a)
            | NodeKind::Not(a)
            | NodeKind::Field(a, _)
            | NodeKind::Is(_, a)
            | NodeKind::OutermostIs(_, a)
            | NodeKind::Coerce(a, _)
            | NodeKind::Mark(a, _)
            | NodeKind::Bind(a, _)
            | NodeKind::KeepOwn(a)
            | NodeKind::Builtin(_, a)
            | NodeKind::Abort(a)
            | NodeKind::EndDefers { next: a, .. }
            | NodeKind::CheckLength { list: a, .. }
            | NodeKind::HasLength { list: a, .. }
            | NodeKind::FieldNamed { object: a, .. }
            | NodeKind::Definition { object: a, .. }
            | NodeKind::Call { callee: a, .. }
            | NodeKind::CallInPlace { callee: a, .. } => *a = node(*a),
            NodeKind::Arith(_, _, a, b)
            | NodeKind::Defer {
                body: a,
                cleanup: b,
            }
            | NodeKind::Compare(_, _, a, b)
            | NodeKind::And(a, b)
            | NodeKind::Or(a, b)
            | NodeKind::Join(_, a, b)
            | NodeKind::Index(_, a, b)
            | NodeKind::Slice(_, a, b)
            | NodeKind::Contains {
                needle: a,
                haystack: b,
                by: None,
                ..
            }
            | NodeKind::Lookup {
                object: a, key: b, ..
            }
            | NodeKind::TestType {
                value: a, ty: b, ..
            }
            | NodeKind::TypeUnion(a, b) => {
                *a = node(*a);
                *b = node(*b);
            }
            NodeKind::Contains {
                needle: a,
                haystack: b,
                by: Some(by),
                ..
            }
            | NodeKind::EqualBy {
                left: a,
                right: b,
                by,
                ..
            } => {
                *a = node(*a);
                *b = node(*b);
                by.project = node(by.project);
            }
            NodeKind::ShowBy { value, by } | NodeKind::KeyBy { value, by } => {
                *value = node(*value);
                by.project = node(by.project);
            }
            NodeKind::Gather { pairs, by, .. } => {
                *pairs = node(*pairs);
                if let Some(by) = by {
                    by.project = node(by.project);
                }
            }
            NodeKind::View { object, .. } => *object = node(*object),
            NodeKind::Chain(operands, _)
            | NodeKind::Guarded(operands)
            | NodeKind::Parallel {
                branches: operands, ..
            }
            | NodeKind::Diverge(operands)
            | NodeKind::Interpolate {
                values: operands, ..
            } => each(operands),
            NodeKind::BuiltinMany(_, operands) => each(operands),
            NodeKind::Object(object) => {
                each(&mut object.spreads);
                each(&mut object.keys);
            }
            NodeKind::List(list) => each(&mut list.spreads),
            NodeKind::Loop(looping) => {
                looping.iterable = looping.iterable.map(node);
                looping.pull = looping.pull.map(node);
                looping.body = body(looping.body);
                looping.control = node(looping.control);
            }
            NodeKind::Range { start, end, .. } => {
                *start = start.map(node);
                *end = end.map(node);
            }
            NodeKind::If {
                condition,
                branches,
            } => {
                *condition = node(*condition);
                *branches = branches.map(node);
            }
            NodeKind::Match {
                scrutinee,
                arms,
                guards,
                ..
            } => {
                *scrutinee = node(*scrutinee);
                each(arms);
                each(guards);
            }
            NodeKind::Specialize {
                function,
                body: instance,
            } => {
                *function = node(*function);
                *instance = body(*instance);
            }
            NodeKind::Closure { body: function, .. } => *function = body(*function),
            NodeKind::Try(trying) => {
                trying.body = body(trying.body);
                trying.catch = trying.catch.map(body);
            }
            NodeKind::Report(report) => {
                each(&mut report.shown);
                report.message = report.message.map(node);
            }
            NodeKind::Throw(error, cause) => {
                *error = node(*error);
                *cause = cause.map(node);
            }
        }
    }
}

/// A part of a program, made apart from the others: its nodes and bodies,
/// numbered from zero, of which [`BodyId::ROOT`] is its root body. See [the
/// module documentation](self).
#[derive(Clone, Debug, Default)]
pub struct Fragment {
    nodes: Vec<Node>,
    bodies: Vec<Body>,
    /// Whether each node's value, computed in full, can fail.
    fails: Vec<bool>,
    /// The properties put on the definitions whose bodies these are: an
    /// entry's and, for a definition of a kind, its body proper's. Kept
    /// apart from the bodies, which few definitions have.
    properties: Vec<(BodyId, Arc<DefinitionProperties>)>,
    signatures: Vec<(BodyId, signatures::InspectedBody)>,
}

impl Fragment {
    /// The node `id` identifies.
    pub fn node(&self, id: NodeId) -> &Node {
        &self.nodes[id.0 as usize]
    }

    /// The body `id` identifies.
    pub fn body(&self, id: BodyId) -> &Body {
        &self.bodies[id.index()]
    }

    /// The properties put on the definition whose body `body` is, if any.
    pub fn properties(&self, body: BodyId) -> Option<&Arc<DefinitionProperties>> {
        let index = self
            .properties
            .binary_search_by_key(&body.index(), |(id, _)| id.index())
            .ok()?;
        Some(&self.properties[index].1)
    }

    /// Constant bodies read no user code. Their only fallible operation
    /// is converting an out-of-range integer to a finite float. Check
    /// just the fragments that could contain such a conversion. A large
    /// integer alone is legal, so the body must decide whether it fails.
    pub(crate) fn property_checks(&self) -> &[(BodyId, Arc<DefinitionProperties>)] {
        if !self.properties.is_empty()
            && self.nodes.iter().any(
                |node| matches!(&node.kind, NodeKind::Const(Value::Int(n)) if n.to_f64().is_err()),
            )
        {
            &self.properties
        } else {
            &[]
        }
    }

    /// How many bodies it has.
    pub(crate) fn body_count(&self) -> usize {
        self.bodies.len()
    }

    /// Whether node `id`'s value, computed in full, can fail.
    pub fn node_fails(&self, id: NodeId) -> bool {
        self.fails[id.0 as usize]
    }

    /// A copy of it whose code refers to the program's tables of type
    /// declarations, conversions and operations, where it referred to
    /// tables of its own: each type declaration numbered `n` in its own is
    /// numbered `types[n]`, each conversion `coercions[n]`, and each
    /// operation `operations[n]`. A fragment built apart that has tables of
    /// its own is linked into a program so: see [`Part::uses_tables`].
    ///
    /// # Panics
    ///
    /// If its code refers to a place that `types`, `coercions` or
    /// `operations` does not give.
    pub fn retabled(&self, types: &[u32], coercions: &[u32], operations: &[u32]) -> Fragment {
        let mut nodes = self.nodes.clone();
        for node in &mut nodes {
            node.kind.retable(types, coercions, operations);
        }
        let mut bodies = self.bodies.clone();
        for body in &mut bodies {
            for ty in &mut body.host_types {
                *ty = ty.retabled(types);
            }
            for coercion in body.host_coercions.iter_mut().flatten() {
                *coercion = Arc::new(coercion.retabled(types, coercions));
            }
        }
        Fragment {
            nodes,
            bodies,
            fails: self.fails.clone(),
            properties: self.properties.clone(),
            signatures: self
                .signatures
                .iter()
                .map(|(body, info)| (*body, info.retabled(types)))
                .collect(),
        }
    }
}

impl TypeTest {
    /// The test, with its types' declarations numbered as `types` gives:
    /// see [`Fragment::retabled`].
    fn retabled(&self, types: &[u32]) -> TypeTest {
        match self {
            TypeTest::Type(ty) => TypeTest::Type(Arc::new(ty.retabled(types))),
            TypeTest::Exact(ty) => TypeTest::Exact(Arc::new(ty.retabled(types))),
            TypeTest::Int
            | TypeTest::Float
            | TypeTest::Bool
            | TypeTest::String
            | TypeTest::None
            | TypeTest::List
            | TypeTest::Range
            | TypeTest::Bytes
            | TypeTest::Object
            | TypeTest::Callable(_)
            | TypeTest::AnyCallable
            | TypeTest::Literal(_)
            | TypeTest::Mark(_)
            | TypeTest::Family(_) => self.clone(),
        }
    }
}

/// Each of `tests`, retabled: see [`Fragment::retabled`].
fn retabled_tests(tests: &[TypeTest], types: &[u32]) -> Vec<TypeTest> {
    tests.iter().map(|test| test.retabled(types)).collect()
}

/// The keys themselves need no translation. Keep sharing the filter
/// when it contains no tests to retable.
fn retable_filter(filter: &mut Arc<KeyFilter>, types: &[u32]) {
    if !filter.tests.is_empty() {
        *filter = Arc::new(KeyFilter {
            keys: filter.keys.clone(),
            tests: filter
                .tests
                .iter()
                .map(|tests| tests.as_deref().map(|tests| retabled_tests(tests, types)))
                .collect(),
        });
    }
}

impl Coercion {
    /// Whether an integer may be converted to a float, which can fail
    /// for a large integer. The checker examines the plan itself. Given
    /// a program, also follow its table of recursive conversions.
    pub fn converts_to_float(&self, program: Option<&Program>) -> bool {
        fn visit(
            plan: &Coercion,
            program: Option<&Program>,
            seen: &mut HashSet<*const Coercion>,
        ) -> bool {
            // An alias can share a whole plan below each of its fields.
            // Only track shared branches and table entries, so an ordinary
            // conversion tree needs no allocation.
            let mut child = |item: &Arc<Coercion>| {
                (Arc::strong_count(item) == 1 || seen.insert(Arc::as_ptr(item)))
                    && visit(item, program, seen)
            };
            match plan {
                Coercion::Float => true,
                // Giving a function a signature does not call it.
                Coercion::Method | Coercion::Arguments(_) => false,
                Coercion::Object { fields, rests, .. } => {
                    fields.iter().flatten().any(&mut child)
                        || rests
                            .iter()
                            .filter_map(|rest| rest.coercion.as_ref())
                            .any(child)
                }
                Coercion::List(item) => child(item),
                Coercion::Projected { plan, .. } => child(plan),
                Coercion::Tuple(items) => items.iter().flatten().any(child),
                Coercion::Union(members) => {
                    members.iter().any(|member| visit(member, program, seen))
                }
                Coercion::ByShape { choices, fallback } => choices
                    .iter()
                    .filter_map(|(_, plan)| plan.as_ref())
                    .chain(fallback)
                    .any(child),
                Coercion::Recursive(index) => program.is_some_and(|table| {
                    let entry = table.coercion(*index);
                    seen.insert(entry) && visit(entry, program, seen)
                }),
                Coercion::Keep(fields) => fields.iter().any(|(_, field)| child(field)),
                Coercion::Plain(inner) => inner.as_ref().is_some_and(child),
                Coercion::UnlessMarked { otherwise, .. } => child(otherwise),
            }
        }
        visit(self, program, &mut HashSet::new())
    }

    /// The conversion, referring to the conversions and type declarations
    /// `coercions` and `types` give: see [`Fragment::retabled`].
    fn retabled(&self, types: &[u32], coercions: &[u32]) -> Coercion {
        self.retable_plan(types, coercions, &mut HashMap::new())
    }

    /// Preserve sharing in a plan: a pair of fields of the same alias
    /// can point at the same conversion, at every level. The original
    /// plan owns every pointer used as a key for the whole walk.
    fn retable_plan(
        &self,
        types: &[u32],
        coercions: &[u32],
        shared: &mut HashMap<*const Coercion, Arc<Coercion>>,
    ) -> Coercion {
        let mut each = |coercion: &Arc<Coercion>| {
            if Arc::strong_count(coercion) == 1 {
                return Arc::new(coercion.retable_plan(types, coercions, shared));
            }
            let key = Arc::as_ptr(coercion);
            if let Some(plan) = shared.get(&key) {
                return Arc::clone(plan);
            }
            let plan = Arc::new(coercion.retable_plan(types, coercions, shared));
            shared.insert(key, Arc::clone(&plan));
            plan
        };
        match self {
            Coercion::Object {
                shape,
                fields,
                rests,
            } => Coercion::Object {
                shape: shape.clone(),
                fields: fields
                    .iter()
                    .map(|field| field.as_ref().map(&mut each))
                    .collect(),
                rests: rests
                    .iter()
                    .map(|rest| KeptRest {
                        keys: rest
                            .keys
                            .as_deref()
                            .map(|tests| retabled_tests(tests, types)),
                        within: rest
                            .within
                            .as_deref()
                            .map(|tests| retabled_tests(tests, types)),
                        coercion: rest.coercion.as_ref().map(&mut each),
                    })
                    .collect(),
            },
            Coercion::List(item) => Coercion::List(each(item)),
            Coercion::Arguments(items) => Coercion::Arguments(
                items
                    .iter()
                    .map(|item| item.as_ref().map(&mut each))
                    .collect(),
            ),
            Coercion::Tuple(items) => Coercion::Tuple(
                items
                    .iter()
                    .map(|item| item.as_ref().map(&mut each))
                    .collect(),
            ),
            Coercion::Union(members) => Coercion::Union(
                members
                    .iter()
                    .map(|member| member.retable_plan(types, coercions, shared))
                    .collect(),
            ),
            Coercion::ByShape { choices, fallback } => Coercion::ByShape {
                choices: choices
                    .iter()
                    .map(|(shape, plan)| (shape.clone(), plan.as_ref().map(&mut each)))
                    .collect(),
                fallback: fallback.as_ref().map(each),
            },
            Coercion::Recursive(index) => Coercion::Recursive(coercions[*index as usize]),
            Coercion::Projected {
                index,
                target,
                plan,
            } => Coercion::Projected {
                index: coercions[*index as usize],
                target: Arc::new(target.retabled(types)),
                plan: each(plan),
            },
            Coercion::Keep(fields) => Coercion::Keep(
                fields
                    .iter()
                    .map(|(name, coercion)| (name.clone(), each(coercion)))
                    .collect(),
            ),
            Coercion::Plain(payload) => Coercion::Plain(payload.as_ref().map(each)),
            Coercion::UnlessMarked { tests, otherwise } => Coercion::UnlessMarked {
                // Marks and families refer to declarations, not table slots.
                tests: tests.clone(),
                otherwise: each(otherwise),
            },
            Coercion::Float | Coercion::Method => self.clone(),
        }
    }
}

/// A program the evaluator can run: fragments, one of which is the entry,
/// whose root node gives the program's value. See [the module
/// documentation](self).
///
/// Programs are built by the checker, which guarantees that every operation
/// is given operands of the kinds it names. The evaluator relies on that.
#[derive(Clone, Debug)]
pub struct Program {
    /// Its fragments, which a program built apart can share: see
    /// [`ProgramBuilder::finish_linked`].
    fragments: Vec<Arc<Fragment>>,
    /// The globals that are slots of each fragment's root body, with their
    /// slots, by fragment: a program's own, so that a fragment can be
    /// shared.
    fragment_globals: Vec<Vec<(GlobalId, Slot)>>,
    /// For each fragment built apart, the program's global that each of
    /// its globals is, by its number there; empty for a fragment of the
    /// program's own builder, whose globals are the program's. See
    /// [`Program::linked`].
    links: Vec<Box<[GlobalId]>>,
    entry: FragmentId,
    root: NodeId,
    /// A specialization whose instance belongs to another fragment.
    specialization_fragments: HashMap<(FragmentId, NodeId), FragmentId>,
    globals: Vec<Global>,
    listed: Box<[ListedDefinition]>,
    coercions: Vec<Coercion>,
    types: Vec<crate::types::TypeDef>,
    /// Only declarations with an attached function, in stable name order.
    pub(crate) data_constructors: Box<[(u32, crate::types::DataConstructor)]>,
    /// The operations its code calls, which [`NodeKind::Operation`]
    /// refers to.
    operations: Vec<Operation>,
    pure_operation: Option<OpId>,
    /// The number of the prelude's `Error`, whose members the language's
    /// own failures are.
    error_family: Option<u64>,
    /// A body whose one input is an error, and whose entry gives its
    /// message.
    message: Option<(FragmentId, BodyId)>,
    /// The command's optional formatter for a completed result.
    pub(crate) debug_body: Option<(FragmentId, BodyId)>,
    /// What is the library's code: see [`Program::set_library_files`].
    library: Library,
    pub(crate) inspected_types: Option<Box<inspect_types::InspectedTypes>>,
}

/// What of a program is the library's code, which a failure is not
/// reported in: its files, by number, and its bodies, by fragment.
#[derive(Clone, Debug, Default)]
struct Library {
    files: Vec<bool>,
    bodies: Vec<Box<[bool]>>,
}

impl Program {
    /// Records the definition globals built by the checker for hosts.
    pub fn set_listed_definitions(&mut self, listed: Box<[ListedDefinition]>) {
        self.listed = listed;
    }

    /// The definitions a host can list, in declaration order.
    pub fn listed_definitions(&self) -> &[ListedDefinition] {
        &self.listed
    }

    /// Records that the files `files` are the library's, the prelude's and
    /// the standard modules', whose failures are reported at the author's
    /// call they arose in (the language design, section 13): so that a
    /// call of the library from any other file is remembered by the values
    /// the library makes in it, for when one fails after the call has
    /// returned. A body is the library's if its entry is in one of them.
    pub fn set_library_files(&mut self, files: &[gcsl2_diagnostics::FileId]) {
        let mut library = Library::default();
        for file in files {
            let index = file.index() as usize;
            if library.files.len() <= index {
                library.files.resize(index + 1, false);
            }
            library.files[index] = true;
        }
        let in_library = |span: Span| {
            library
                .files
                .get(span.file.index() as usize)
                .copied()
                .unwrap_or(false)
        };
        library.bodies = self
            .fragments
            .iter()
            .map(|fragment| {
                fragment
                    .bodies
                    .iter()
                    .map(|body| {
                        body.entry_node()
                            .is_some_and(|node| in_library(fragment.node(node).span))
                    })
                    .collect()
            })
            .collect();
        self.library = library;
    }

    /// The call at `place` of the body `callee`, which the code makes there,
    /// if it is a call of the library from the author's code: one whose
    /// place is in no file of the library, of a body of the library's. See
    /// [`Program::set_library_files`].
    pub(crate) fn library_entered(
        &self,
        place: Span,
        (fragment, body): (FragmentId, BodyId),
    ) -> Option<crate::TraceStep> {
        let library = &self.library;
        let callee = library
            .bodies
            .get(fragment.index())
            .and_then(|bodies| bodies.get(body.index()))
            .copied()?;
        let author = !library
            .files
            .get(place.file.index() as usize)
            .copied()
            .unwrap_or(false);
        (callee && author).then(|| match self.body((fragment, body)).definition() {
            Some(definition) => crate::TraceStep::DefinedCall { place, definition },
            None => crate::TraceStep::Call(place),
        })
    }
    /// Records the bundled debug operation, which is a pass-through
    /// when used with the host that answers nothing.
    pub fn set_pure_operation(&mut self, index: usize) {
        self.pure_operation = Some(OpId::new(index));
    }

    pub(crate) fn operation_needs_host(&self, op: OpId) -> bool {
        self.pure_operation != Some(op)
    }

    /// The fragment whose root node gives the program's value.
    pub fn entry(&self) -> FragmentId {
        self.entry
    }

    /// The node whose value is the program's: a node of the entry's
    /// [`BodyId::ROOT`].
    pub fn root(&self) -> NodeId {
        self.root
    }

    pub(crate) fn specialization_fragment(&self, fragment: FragmentId, node: NodeId) -> FragmentId {
        self.specialization_fragments
            .get(&(fragment, node))
            .copied()
            .unwrap_or(fragment)
    }

    /// The fragment `id` identifies.
    pub fn fragment(&self, id: FragmentId) -> &Fragment {
        &self.fragments[id.index()]
    }

    /// The globals that are slots of fragment `id`'s root body, with their
    /// slots.
    pub fn fragment_globals(&self, id: FragmentId) -> &[(GlobalId, Slot)] {
        &self.fragment_globals[id.index()]
    }

    /// Body `body` of fragment `fragment`.
    pub fn body(&self, (fragment, body): (FragmentId, BodyId)) -> &Body {
        self.fragment(fragment).body(body)
    }

    /// How many fragments it has.
    pub fn fragment_count(&self) -> usize {
        self.fragments.len()
    }

    /// The global `id` identifies.
    pub fn global(&self, id: GlobalId) -> Global {
        self.globals[id.index()]
    }

    /// The program's global that a [`NodeKind::Global`] of fragment
    /// `fragment` reads as `id`: `id` itself, unless the fragment was built
    /// apart, whose globals are numbered in it from zero, in the order
    /// they were made, and linked to the program's: see
    /// [`ProgramBuilder::finish_apart`].
    pub fn linked(&self, fragment: FragmentId, id: GlobalId) -> GlobalId {
        let links = &self.links[fragment.index()];
        if links.is_empty() {
            id
        } else {
            links[id.index()]
        }
    }

    /// How many globals it has.
    pub fn global_count(&self) -> usize {
        self.globals.len()
    }

    /// The conversion numbered `index` in the table, which
    /// [`Coercion::Recursive`] refers to.
    pub fn coercion(&self, index: u32) -> &Coercion {
        &self.coercions[index as usize]
    }

    /// The type declaration numbered `index` in the table, which a type
    /// as a value refers to.
    pub fn type_def(&self, index: u32) -> &crate::types::TypeDef {
        &self.types[index as usize]
    }

    /// Installs constructors after linking. Definition globals and type
    /// indices belong to this program, never to a reusable fragment.
    pub fn set_data_constructors(
        &mut self,
        mut entries: Vec<(u32, crate::types::DataConstructor)>,
    ) {
        entries.sort_by(|(a, _), (b, _)| self.type_def(*a).name.cmp(&self.type_def(*b).name));
        self.data_constructors = entries.into_boxed_slice();
    }

    pub(crate) fn data_constructor(&self, index: u32) -> Option<&crate::types::DataConstructor> {
        let name = &self.type_def(index).name;
        let start = self
            .data_constructors
            .partition_point(|(id, _)| &self.type_def(*id).name < name);
        self.data_constructors[start..]
            .iter()
            .take_while(|(id, _)| &self.type_def(*id).name == name)
            .find_map(|(id, ctor)| (*id == index).then_some(ctor))
    }

    /// The type declarations of the table, each at its index.
    pub(crate) fn type_defs(&self) -> &[crate::types::TypeDef] {
        &self.types
    }

    /// The operation `id` identifies in the table.
    pub fn operation(&self, id: OpId) -> &Operation {
        &self.operations[id.index()]
    }

    /// How many operations the table holds.
    pub fn operation_count(&self) -> usize {
        self.operations.len()
    }

    /// The operations of the table, each at its [`OpId`]'s index.
    pub fn operations(&self) -> &[Operation] {
        &self.operations
    }

    /// Gives an operation the name its host binds it by.
    ///
    /// # Panics
    ///
    /// If the position is outside the operation table.
    pub fn name_operation(&mut self, index: usize, name: Arc<str>) {
        self.operations[index].name = name;
    }

    /// The number of the prelude's `Error`, if the program has one.
    pub fn error_family(&self) -> Option<u64> {
        self.error_family
    }

    /// The body that gives an error's message, and its fragment, if the
    /// program has one.
    pub fn message_body(&self) -> Option<(FragmentId, BodyId)> {
        self.message
    }
}

/// A fragment built apart from the program it is linked into, as a
/// definition checked alone is: see [`ProgramBuilder::finish_apart`].
#[derive(Clone, Debug)]
pub struct Part {
    fragment: Arc<Fragment>,
    needs_message: bool,
    /// How many globals it reads, each a slot of a fragment built apart
    /// from it, numbered from zero in the order they were made.
    globals: usize,
    coercions: Vec<Coercion>,
    types: Vec<crate::types::TypeDef>,
    operations: Vec<Operation>,
}

impl Part {
    /// Whether this part's own code can need the program's error message
    /// body. Each part it refers to is checked separately.
    pub fn needs_message(&self) -> bool {
        self.needs_message
    }

    /// The operations its own table holds, which its code refers to by
    /// their places there, with their types numbered in its own table of
    /// type declarations. A program that links it puts each in its own
    /// table, and renumbers its code as [`Fragment::retabled`] does.
    pub fn operations(&self) -> &[Operation] {
        &self.operations
    }

    /// Its fragment.
    pub fn fragment(&self) -> &Arc<Fragment> {
        &self.fragment
    }

    /// How many globals it reads: a program it is linked into gives one
    /// of its own for each, in order.
    pub fn global_count(&self) -> usize {
        self.globals
    }

    /// Whether its code refers to its own tables of type declarations,
    /// conversions or operations, which a program it is linked into does
    /// not have: it is then linked as [`Fragment::retabled`] renumbers it.
    pub fn uses_tables(&self) -> bool {
        !self.types.is_empty() || !self.coercions.is_empty() || !self.operations.is_empty()
    }

    /// How many type declarations, and how many conversions, its own
    /// tables hold.
    pub fn table_sizes(&self) -> (usize, usize) {
        (self.types.len(), self.coercions.len())
    }
}

/// A fragment built apart, to link into a program: see
/// [`ProgramBuilder::finish_linked`].
#[derive(Clone, Debug)]
pub struct Linked {
    /// The fragment.
    pub fragment: Arc<Fragment>,
    /// The slot of its root body that the program's global is.
    pub slot: Slot,
    /// The program's global that each of the fragment's globals is, by
    /// its number in the fragment.
    pub links: Box<[GlobalId]>,
}

/// A point in building a program, which a [`ProgramBuilder`] can go back
/// to: see [`ProgramBuilder::checkpoint`].
#[derive(Clone, Debug)]
pub struct Checkpoint {
    nodes: usize,
    bodies: usize,
    properties: usize,
    signatures: usize,
    globals: usize,
    switches: usize,
    /// The bodies open then, with how many initializers each had.
    open: Vec<(BodyId, usize)>,
}

/// How many nodes a [`ProgramBuilder`] keeps in each chunk.
const CHUNK: usize = 4096;

/// A global, while a program is built: a slot of a fragment's root body,
/// and, if it holds a function made to be read from other fragments, the
/// function's body.
#[derive(Clone, Copy, Debug)]
struct BuiltGlobal {
    root: BodyId,
    slot: Slot,
    function: Option<BodyId>,
    /// Whether it is a slot of a fragment built apart, which
    /// [`finish_linked`](ProgramBuilder::finish_linked) is given, rather
    /// than of this builder's: `root` and `slot` then mean nothing.
    external: bool,
}

/// Builds a [`Program`] node by node. A node can only refer to nodes and
/// slots added before it, and a slot only to a node added before it, so a
/// program never has a cycle.
///
/// Nodes and slots are added to the innermost body being built: the root
/// body at first, and the body most recently begun after
/// [`begin_body`](Self::begin_body). A node's operands must belong to its
/// own body.
///
/// A builder builds every fragment of a program at once, numbering their
/// nodes and bodies together, and [`finish`](Self::finish) numbers each
/// fragment's from zero. A fragment is begun with
/// [`begin_fragment`](Self::begin_fragment), whose root body is then built
/// by opening it with [`open_only`](Self::open_only). The first fragment's
/// root is [`BodyId::ROOT`], open at first.
#[derive(Clone, Debug)]
pub struct ProgramBuilder {
    /// The nodes, in chunks of [`CHUNK`], so that
    /// [`finish`](Self::finish) can move them to their fragments a chunk
    /// at a time, letting each go, rather than hold every node twice.
    nodes: Vec<Vec<Node>>,
    /// The body each node belongs to.
    node_bodies: Vec<BodyId>,
    bodies: Vec<Body>,
    /// The properties put on the definitions whose bodies these are: see
    /// [`Fragment::properties`].
    properties: Vec<(BodyId, Arc<DefinitionProperties>)>,
    signatures: Vec<signatures::Record>,
    /// The fragment each body belongs to, by its place in `roots`.
    fragments: Vec<u32>,
    /// The root body of each fragment, in the order they were begun.
    roots: Vec<BodyId>,
    /// The globals, in the order they were made.
    globals: Vec<BuiltGlobal>,
    /// The global that is each slot of a root body.
    global_at: std::collections::HashMap<(BodyId, Slot), GlobalId>,
    /// The global that holds a function made from each body, to be read
    /// from other fragments.
    function_globals: std::collections::HashMap<BodyId, GlobalId>,
    /// The bodies opened while a checkpoint is open, with how many
    /// initializers each had then, so that going back to it can forget the
    /// slots added to them since: see [`restore`](Self::restore).
    switches: Vec<(BodyId, usize)>,
    /// How many checkpoints are open, neither gone back to nor kept.
    trials: usize,
    /// The bodies being built, innermost last.
    open: Vec<BodyId>,
    /// The conversions [`Coercion::Recursive`] refers to.
    coercions: Vec<Coercion>,
    /// The type declarations that types as values refer to.
    types: Vec<crate::types::TypeDef>,
    /// The operations [`NodeKind::Operation`] refers to.
    operations: Vec<Operation>,
    /// Whether each node's value, computed in full, can fail.
    fails: Vec<bool>,
    /// The initializers of the slots that are ordered steps.
    steps: std::collections::HashSet<NodeId>,
    error_family: Option<u64>,
    message: Option<BodyId>,
    debug_body: Option<BodyId>,
    /// First node that can require `Error.message`, so restoring a trial
    /// can clear the flag without scanning the remaining code.
    first_message: Option<usize>,
}

impl Default for ProgramBuilder {
    fn default() -> Self {
        Self {
            nodes: Vec::new(),
            node_bodies: Vec::new(),
            bodies: vec![Body::default()],
            fragments: vec![0],
            roots: vec![BodyId::ROOT],
            globals: Vec::new(),
            global_at: std::collections::HashMap::new(),
            function_globals: std::collections::HashMap::new(),
            switches: Vec::new(),
            trials: 0,
            open: vec![BodyId::ROOT],
            coercions: Vec::new(),
            types: Vec::new(),
            operations: Vec::new(),
            fails: Vec::new(),
            steps: std::collections::HashSet::new(),
            error_family: None,
            message: None,
            debug_body: None,
            first_message: None,
            properties: Vec::new(),
            signatures: Vec::new(),
        }
    }
}

impl ProgramBuilder {
    /// An empty builder.
    pub fn new() -> Self {
        Self::default()
    }

    /// The body nodes are being added to.
    pub fn current_body(&self) -> BodyId {
        *self.open.last().expect("the root body is always open")
    }

    /// How many bodies are open: one more than the number of bodies around
    /// the current one.
    pub fn depth(&self) -> usize {
        self.open.len()
    }

    /// Adds a node to the current body and returns its identifier.
    ///
    /// # Panics
    ///
    /// If an operand was not returned by this builder or belongs to another
    /// body, if a slot it refers to does not exist yet, or if the program
    /// has `u32::MAX` nodes.
    pub fn add(&mut self, kind: NodeKind, span: Span) -> NodeId {
        let len = self.node_bodies.len();
        let body = self.current_body();
        assert!(
            kind.operands().all(|operand| (operand.0 as usize) < len
                && self.node_bodies[operand.0 as usize] == body),
            "operands must be added first, to the same body"
        );
        match &kind {
            NodeKind::Chain(operands, comparisons) => assert!(
                operands.len() >= 3 && operands.len() == comparisons.len() + 1,
                "a chain has at least three operands, one more than its comparisons"
            ),
            NodeKind::Load(slot) | NodeKind::Bind(_, slot) => self.check_slot(*slot),
            NodeKind::Global(global) => {
                let made = self.globals[global.index()];
                assert!(
                    made.external
                        || self.fragments[made.root.index()]
                            != self.fragments[self.open[0].index()],
                    "a global is read from another fragment"
                );
            }
            NodeKind::List(list) => {
                for source in &list.items {
                    match *source {
                        ListSource::Slot(slot) => self.check_slot(slot),
                        ListSource::Spread(spread) => assert!(
                            (spread as usize) < list.spreads.len(),
                            "items come from one of the list's spreads"
                        ),
                    }
                }
            }
            NodeKind::Loop(node) => self.check_loop(node),
            NodeKind::Call { args, .. } => {
                for slot in args.iter().flatten() {
                    self.check_slot(*slot);
                }
            }
            NodeKind::CallInPlace { args, state, .. } => {
                for slot in args.iter().flatten() {
                    self.check_slot(*slot);
                }
                self.check_slot(*state);
            }
            NodeKind::Operation { op, inputs } => {
                // A host can return an error or relay a failure.
                self.first_message.get_or_insert(len);
                assert!(
                    op.index() < self.operations.len(),
                    "an operation is added to the table first"
                );
                for slot in inputs {
                    self.check_slot(*slot);
                }
            }
            NodeKind::Throw(..) | NodeKind::Abort(_) => {
                self.first_message.get_or_insert(len);
            }
            NodeKind::Closure {
                this: Some(this), ..
            } => self.check_slot(*this),
            NodeKind::Match {
                tests,
                arms,
                guards,
                ..
            } => {
                assert_eq!(tests.len(), arms.len(), "a match has a test for each arm");
                assert!(
                    tests.iter().all(|test| match test {
                        ArmTest::Guard(index) => (*index as usize) < guards.len(),
                        _ => true,
                    }),
                    "a match's tests refer to its guards"
                );
            }
            NodeKind::Interpolate { texts, values } => assert_eq!(
                texts.len(),
                values.len() + 1,
                "an interpolation has one more text than values"
            ),
            NodeKind::Object(object) => {
                assert_eq!(
                    object.shape.fields().len(),
                    object.fields.len(),
                    "an object has a source for each field"
                );
                for dynamic in &object.dynamic {
                    match *dynamic {
                        Dynamic::Spread { spread, .. } => assert!(
                            (spread as usize) < object.spreads.len(),
                            "a spread is one of the object's spreads"
                        ),
                        Dynamic::Entry { key, value, .. } => {
                            assert!(
                                (key as usize) < object.keys.len(),
                                "a key is one of the object's keys"
                            );
                            self.check_slot(value);
                        }
                    }
                }
                for source in &object.fields {
                    match *source {
                        FieldSource::Slot(slot) => self.check_slot(slot),
                        FieldSource::Spread { spread, .. } => assert!(
                            (spread as usize) < object.spreads.len(),
                            "a field comes from one of the object's spreads"
                        ),
                    }
                }
                for (_, source) in object.definitions() {
                    match *source {
                        DefinitionSource::Slot(slot) => self.check_slot(slot),
                        DefinitionSource::Spread(spread) => assert!(
                            (spread as usize) < object.spreads.len(),
                            "a definition comes from one of the object's spreads"
                        ),
                    }
                }
            }
            _ => {}
        }
        let id = NodeId(u32::try_from(len).expect("too many nodes"));
        // The first chunk grows as nodes are added, so that a builder of a
        // few nodes, as a definition checked alone has, holds room for no
        // more than it needs; each later one is made whole.
        if self.nodes.last().is_none_or(|chunk| chunk.len() == CHUNK) {
            let room = if self.nodes.is_empty() { 0 } else { CHUNK };
            self.nodes.push(Vec::with_capacity(room));
        }
        self.nodes
            .last_mut()
            .expect("made above")
            .push(Node { kind, span });
        self.node_bodies.push(body);
        self.fails.push(false);
        id
    }

    /// Node `id`.
    fn node(&self, id: NodeId) -> &Node {
        let index = id.0 as usize;
        &self.nodes[index / CHUNK][index % CHUNK]
    }

    /// Records whether node `id`'s value, computed in full, can fail. A
    /// node cannot until this says it can.
    pub fn set_fails(&mut self, id: NodeId, fails: bool) {
        self.fails[id.0 as usize] = fails;
    }

    /// Whether node `id`'s value, computed in full, can fail, as recorded.
    pub fn fails(&self, id: NodeId) -> bool {
        self.fails[id.0 as usize]
    }

    /// What node `id` computes.
    pub fn kind(&self, id: NodeId) -> &NodeKind {
        &self.node(id).kind
    }

    /// Records whether input `input` of `body` can fail, once computed in
    /// full: whether what is given for it can.
    pub fn set_input_fails(&mut self, body: BodyId, input: usize, fails: bool) {
        let body = &mut self.bodies[body.index()];
        if body.input_fails.len() <= input {
            body.input_fails.resize(input + 1, false);
        }
        body.input_fails[input] = fails;
    }

    /// Records that `slot` of `body` is an ordered step: see
    /// [`Body::is_step`]. An input is never one, and is left as it is.
    pub fn set_step(&mut self, body: BodyId, slot: Slot) {
        let body = &self.bodies[body.index()];
        if let Some(index) = slot.index().checked_sub(body.inputs as usize) {
            self.steps.insert(body.initializers[index]);
        }
    }

    /// Whether `slot` of `body` is a step, as [`set_step`](Self::set_step)
    /// made it.
    pub fn slot_is_step(&self, body: BodyId, slot: Slot) -> bool {
        let body = &self.bodies[body.index()];
        slot.index()
            .checked_sub(body.inputs as usize)
            .is_some_and(|index| self.steps.contains(&body.initializers[index]))
    }

    /// The initializer of a slot in the body being built, unless it is
    /// an input. Its operands can be used in this body too.
    pub fn local_initializer(&self, slot: Slot) -> Option<NodeId> {
        self.bodies[self.current_body().index()].initializer(slot)
    }

    /// Whether `slot` of `body` can fail, once computed in full, as recorded
    /// for its initializer or for the input it is.
    pub fn slot_fails(&self, body: BodyId, slot: Slot) -> bool {
        let body = &self.bodies[body.index()];
        match slot.index().checked_sub(body.inputs as usize) {
            Some(index) => self.fails[body.initializers[index].0 as usize],
            None => body.input_fails.get(slot.index()).copied().unwrap_or(false),
        }
    }

    /// Records the number of the prelude's `Error`.
    pub fn set_error_family(&mut self, family: u64) {
        self.error_family = Some(family);
    }

    /// Whether this builder contains a throw, an abort or a host operation.
    /// The runtime reports its own errors directly, even when they have
    /// values a catch can inspect. Rethrowing one needs a message body.
    /// This excludes separately linked [parts](Part).
    pub fn needs_message(&self) -> bool {
        self.first_message.is_some()
    }

    /// Records the body that gives an error's message: one whose one input
    /// is the error.
    pub fn set_message_body(&mut self, body: BodyId) {
        self.message = Some(body);
    }

    /// Records the command's one-input formatter for the program result.
    pub fn set_debug_body(&mut self, body: BodyId) {
        self.debug_body = Some(body);
    }

    /// Asserts that a loop's body is ended, and that its parts exist.
    fn check_loop(&self, node: &LoopNode) {
        let body = &self.bodies[node.body.index()];
        assert!(
            !self.open.contains(&node.body),
            "a loop's body must be ended"
        );
        assert!(
            (node.control.0 as usize) < self.node_bodies.len()
                && self.node_bodies[node.control.0 as usize] == node.body,
            "a loop's control is a node of its body"
        );
        assert_eq!(
            body.input_count(),
            node.iterate.inputs() + node.initial.len(),
            "a loop's body has an input for its item and each carried binding"
        );
        assert_eq!(
            node.iterable.is_some(),
            node.iterate != Iterate::Nothing,
            "a loop has a value to iterate if it iterates something"
        );
        assert_eq!(
            node.pull.is_some(),
            node.iterate.pulls(),
            "a loop has a function to pull with if it pulls its items"
        );
        for slot in &node.initial {
            self.check_slot(*slot);
        }
        for exit in &node.exits {
            assert_eq!(
                exit.carried.len(),
                node.initial.len(),
                "an exit gives each carried binding a value"
            );
            for slot in exit.carried.iter().chain(&exit.value) {
                assert!(
                    slot.index() < body.slot_count(),
                    "an exit's slots are slots of the loop's body"
                );
            }
        }
    }

    /// Asserts that `slot` exists, seen from the current body.
    fn check_slot(&self, slot: SlotRef) {
        let up = slot.up as usize;
        assert!(up < self.open.len(), "a slot's body must be open");
        let body = self.open[self.open.len() - 1 - up];
        assert!(
            slot.slot.index() < self.bodies[body.index()].slot_count(),
            "slots must be added first"
        );
    }

    /// Adds a slot to the current body whose value `initializer` computes,
    /// and returns it.
    ///
    /// # Panics
    ///
    /// If `initializer` was not returned by this builder or belongs to
    /// another body, or the body has `u32::MAX` slots.
    pub fn slot(&mut self, initializer: NodeId) -> Slot {
        let body = self.current_body();
        assert!(
            (initializer.0 as usize) < self.node_bodies.len()
                && self.node_bodies[initializer.0 as usize] == body,
            "initializers must be added first, to the same body"
        );
        let body = &mut self.bodies[body.index()];
        let slot = Slot::new(body.slot_count());
        body.initializers.push(initializer);
        slot
    }

    /// Discards table entries created by a declaration trial after its
    /// nodes and slots have been restored. The checker also discards the
    /// matching entries of its own index tables. Ordinary body trials
    /// retain entries on both sides for reuse.
    pub fn restore_declaration_tables(
        &mut self,
        types: usize,
        coercions: usize,
        operations: usize,
    ) {
        debug_assert_eq!(self.trials, 0);
        debug_assert!(types <= self.types.len());
        debug_assert!(coercions <= self.coercions.len());
        debug_assert!(operations <= self.operations.len());
        self.types.truncate(types);
        self.coercions.truncate(coercions);
        self.operations.truncate(operations);
    }

    /// The point the builder has reached, to go back to with
    /// [`restore`](Self::restore).
    pub fn checkpoint(&mut self) -> Checkpoint {
        self.trials += 1;
        Checkpoint {
            nodes: self.node_bodies.len(),
            bodies: self.bodies.len(),
            properties: self.properties.len(),
            signatures: self.signatures.len(),
            globals: self.globals.len(),
            switches: self.switches.len(),
            open: self
                .open
                .iter()
                .map(|body| (*body, self.bodies[body.index()].initializers.len()))
                .collect(),
        }
    }

    /// Goes back to `checkpoint`, forgetting every node, slot, body and
    /// global added since. Slots are only added to open bodies: those open
    /// then, and those opened since, which are logged when they are opened.
    ///
    /// # Panics
    ///
    /// If the bodies open now are not those open at `checkpoint`.
    pub fn restore(&mut self, checkpoint: Checkpoint) {
        assert!(
            self.open
                .iter()
                .eq(checkpoint.open.iter().map(|(body, _)| body)),
            "the same bodies are open"
        );
        let chunks = checkpoint.nodes.div_ceil(CHUNK);
        self.nodes.truncate(chunks);
        if let Some(chunk) = self.nodes.last_mut() {
            chunk.truncate(checkpoint.nodes - (chunks - 1) * CHUNK);
        }
        self.node_bodies.truncate(checkpoint.nodes);
        self.first_message = self.first_message.filter(|at| *at < checkpoint.nodes);
        self.fails.truncate(checkpoint.nodes);
        self.steps
            .retain(|node| (node.0 as usize) < checkpoint.nodes);
        self.bodies.truncate(checkpoint.bodies);
        self.properties.truncate(checkpoint.properties);
        self.signatures.truncate(checkpoint.signatures);
        self.fragments.truncate(checkpoint.bodies);
        self.roots.retain(|root| root.index() < checkpoint.bodies);
        // The earliest record of each body opened since is the one that
        // counts, so they are undone from the last.
        for (body, initializers) in self.switches.drain(checkpoint.switches..).rev() {
            if let Some(body) = self.bodies.get_mut(body.index()) {
                body.initializers.truncate(initializers);
            }
        }
        for (body, initializers) in checkpoint.open {
            self.bodies[body.index()]
                .initializers
                .truncate(initializers);
        }
        for global in self.globals.drain(checkpoint.globals..) {
            if global.external {
                continue;
            }
            self.global_at.remove(&(global.root, global.slot));
            if let Some(function) = global.function {
                self.function_globals.remove(&function);
            }
        }
        self.end_trial();
    }

    /// Keeps what was built since `checkpoint`, which is not gone back to.
    pub fn keep(&mut self, checkpoint: Checkpoint) {
        let _ = checkpoint;
        self.end_trial();
    }

    /// Ends a trial: once none is open, nothing needs to be undone.
    fn end_trial(&mut self) {
        self.trials -= 1;
        if self.trials == 0 {
            self.switches.clear();
        }
    }

    /// Records the bodies open now, with how many initializers each has,
    /// if a checkpoint is open: they may not have been open then.
    fn log_open(&mut self) {
        if self.trials == 0 {
            return;
        }
        for body in &self.open {
            self.switches
                .push((*body, self.bodies[body.index()].initializers.len()));
        }
    }

    /// Begins a new fragment, whose root body it returns, which is not
    /// open: see [`open_only`](Self::open_only).
    ///
    /// # Panics
    ///
    /// If the program has `u32::MAX` bodies.
    pub fn begin_fragment(&mut self) -> BodyId {
        let id = BodyId(u32::try_from(self.bodies.len()).expect("too many bodies"));
        self.bodies.push(Body::default());
        self.fragments
            .push(u32::try_from(self.roots.len()).expect("fewer than 2 ** 32 fragments"));
        self.roots.push(id);
        id
    }

    /// The root body of the fragment `body` belongs to.
    pub fn root_of(&self, body: BodyId) -> BodyId {
        self.roots[self.fragments[body.index()] as usize]
    }

    /// The root body of the fragment being built.
    pub fn current_root(&self) -> BodyId {
        self.open[0]
    }

    /// The global that is `slot` of `root`, a fragment's root body, for
    /// code in another fragment to read.
    ///
    /// # Panics
    ///
    /// If `root` is not a fragment's root, or has no such slot.
    pub fn global(&mut self, root: BodyId, slot: Slot) -> GlobalId {
        if let Some(global) = self.global_at.get(&(root, slot)) {
            return *global;
        }
        self.new_global(root, slot, None)
    }

    /// The global that holds a function made from `body` in its fragment's
    /// root body, if one has been made: see
    /// [`function_global`](Self::function_global).
    pub fn global_function(&self, body: BodyId) -> Option<GlobalId> {
        self.function_globals.get(&body).copied()
    }

    /// Makes `slot` of `root`, which holds a function made from `body`, a
    /// global, for code in other fragments to read.
    ///
    /// # Panics
    ///
    /// If `root` is not a fragment's root, or has no such slot.
    pub fn function_global(&mut self, root: BodyId, slot: Slot, body: BodyId) -> GlobalId {
        let global = self.new_global(root, slot, Some(body));
        self.function_globals.insert(body, global);
        global
    }

    fn new_global(&mut self, root: BodyId, slot: Slot, function: Option<BodyId>) -> GlobalId {
        assert_eq!(
            self.root_of(root),
            root,
            "a global is a slot of a root body"
        );
        assert!(
            slot.index() < self.bodies[root.index()].slot_count(),
            "a global's slot exists"
        );
        let global =
            GlobalId(u32::try_from(self.globals.len()).expect("fewer than 2 ** 32 globals"));
        self.globals.push(BuiltGlobal {
            root,
            slot,
            function,
            external: false,
        });
        self.global_at.insert((root, slot), global);
        global
    }

    /// A new global that is a slot of a fragment built apart from this
    /// builder, as a definition checked alone is: which fragment, and
    /// which slot, is given to [`finish_linked`](Self::finish_linked),
    /// in the order such globals were made.
    ///
    /// # Panics
    ///
    /// If the program has `u32::MAX` globals.
    pub fn external_global(&mut self) -> GlobalId {
        let global =
            GlobalId(u32::try_from(self.globals.len()).expect("fewer than 2 ** 32 globals"));
        self.globals.push(BuiltGlobal {
            root: BodyId::ROOT,
            slot: Slot(0),
            function: None,
            external: true,
        });
        global
    }

    /// Whether `global` is a slot of a fragment built apart: see
    /// [`external_global`](Self::external_global).
    pub fn is_external(&self, global: GlobalId) -> bool {
        self.globals[global.index()].external
    }

    /// Every global that is a slot of a fragment built apart, in the order
    /// they were made: those [`finish_linked`](Self::finish_linked) is to
    /// be given a fragment for.
    pub fn external_globals(&self) -> Vec<GlobalId> {
        (0..self.globals.len())
            .filter(|index| self.globals[*index].external)
            .map(|index| GlobalId(u32::try_from(index).expect("fewer than 2 ** 32 globals")))
            .collect()
    }

    /// The root body, and the slot of it, that `global` is.
    ///
    /// # Panics
    ///
    /// If `global` is a slot of a fragment built apart.
    pub fn global_slot(&self, global: GlobalId) -> (BodyId, Slot) {
        let made = self.globals[global.index()];
        assert!(!made.external, "a global built apart has no slot here");
        (made.root, made.slot)
    }

    /// Begins a new body inside the current one, with `inputs` input
    /// slots, which are the slots numbered from zero. Nodes and slots are
    /// added to it until [`end_body`](Self::end_body).
    ///
    /// # Panics
    ///
    /// If the program has `u32::MAX` bodies, or the body that many inputs.
    pub fn begin_body(&mut self, inputs: usize) -> BodyId {
        let id = BodyId(u32::try_from(self.bodies.len()).expect("too many bodies"));
        self.bodies.push(Body {
            inputs: u32::try_from(inputs).expect("too many inputs"),
            ..Body::default()
        });
        self.fragments
            .push(self.fragments[self.current_body().index()]);
        self.open.push(id);
        id
    }

    /// Input `index` of the current body.
    ///
    /// # Panics
    ///
    /// If the current body has no such input.
    pub fn input(&self, index: usize) -> Slot {
        let body = &self.bodies[self.current_body().index()];
        assert!(index < body.input_count(), "no such input");
        Slot::new(index)
    }

    /// Makes `node`, a node of `body`, the node a function's body gives its
    /// result from.
    ///
    /// # Panics
    ///
    /// If `node` is not a node of `body`.
    pub fn set_entry(&mut self, body: BodyId, node: NodeId) {
        assert!(
            (node.0 as usize) < self.node_bodies.len() && self.node_bodies[node.0 as usize] == body,
            "a body's entry is one of its nodes"
        );
        self.bodies[body.index()].entry_node = Some(node);
    }

    /// Records the source location of a definition with this body.
    pub fn set_definition(&mut self, body: BodyId, span: Span) {
        self.bodies[body.index()].definition = Some(span);
    }

    /// Marks the bundled prelude's private `pullNext` definition.
    #[doc(hidden)]
    pub fn set_iterator_pull(&mut self, body: BodyId) {
        self.bodies[body.index()].iterator_pull = true;
    }

    /// Marks the bundled iterable library's private `joined` definition.
    #[doc(hidden)]
    pub fn set_joined(&mut self, body: BodyId) {
        self.bodies[body.index()].joined = true;
    }

    /// Records the properties put on the definition with this body.
    pub fn set_properties(&mut self, body: BodyId, properties: Arc<DefinitionProperties>) {
        self.properties.push((body, properties));
    }

    /// Makes input `input` of the current body one that can be left out,
    /// taking the value of `slot` then. A default is computed in the run it
    /// is needed in, so it can read the inputs before it.
    ///
    /// # Panics
    ///
    /// If the current body has no such input or slot.
    pub fn set_default(&mut self, input: usize, slot: Slot) {
        let current = self.current_body();
        let body = &mut self.bodies[current.index()];
        assert!(input < body.input_count(), "no such input");
        assert!(
            slot.index() >= body.input_count() && slot.index() < body.slot_count(),
            "a default is a slot with an initializer"
        );
        body.defaults.push((
            u32::try_from(input).expect("fewer than 2 ** 32 inputs"),
            slot,
        ));
    }

    /// Makes the current body a function in an object, whose first input is
    /// the object it is called on.
    pub fn set_method(&mut self) {
        let body = self.current_body();
        self.bodies[body.index()].method = true;
    }

    /// Makes `body` an instance of the lambda that `lambda` stands for: a
    /// body for one call's types of arguments. A value of the lambda holds
    /// the values that any of its instances reads, so each instance, and
    /// the lambda's own body, which never runs, read the same ones.
    ///
    /// # Panics
    ///
    /// If `body` was begun before `lambda`: an instance is checked after
    /// the lambda is made.
    pub fn set_instance_of(&mut self, body: BodyId, lambda: BodyId) {
        assert!(
            lambda.index() < body.index(),
            "an instance is begun after its lambda"
        );
        self.bodies[body.index()].instance_of = Some(lambda);
        self.bodies[lambda.index()].instances.push(body);
    }

    /// Opens `bodies`, outermost first, in place of those open now, which
    /// it returns: a fragment's root, to build it, or the bodies a lambda
    /// was made in, which may have ended, to add an instance of it.
    /// [`reopen_only`](Self::reopen_only) opens those again.
    ///
    /// # Panics
    ///
    /// If the first of `bodies` is not a fragment's root, or each is not
    /// inside the one before.
    pub fn open_only(&mut self, bodies: Vec<BodyId>) -> Vec<BodyId> {
        assert!(
            bodies
                .first()
                .is_some_and(|first| self.root_of(*first) == *first),
            "a fragment's root is open"
        );
        assert!(
            bodies
                .windows(2)
                .all(|pair| pair[0].index() < pair[1].index()
                    && self.fragments[pair[0].index()] == self.fragments[pair[1].index()]),
            "the bodies open are of one fragment, each inside the one before"
        );
        let open = std::mem::replace(&mut self.open, bodies);
        self.log_open();
        open
    }

    /// Opens again the bodies [`open_only`](Self::open_only) replaced.
    pub fn reopen_only(&mut self, bodies: Vec<BodyId>) {
        self.open = bodies;
        self.log_open();
    }

    /// A place in the table of conversions, which converts nothing until
    /// [`set_coercion`](Self::set_coercion) fills it: for the conversion of
    /// a type that refers to itself, which refers to this place.
    pub fn reserve_coercion(&mut self) -> u32 {
        let index = u32::try_from(self.coercions.len()).expect("fewer than 2 ** 32 conversions");
        self.coercions.push(Coercion::Union(Vec::new()));
        index
    }

    /// Adds a type declaration to the table, whose meaning
    /// [`set_type_def`](Self::set_type_def) can set later, and returns its
    /// number.
    pub fn add_type_def(&mut self, def: crate::types::TypeDef) -> u32 {
        let index = u32::try_from(self.types.len()).expect("fewer than 2 ** 32 types");
        self.types.push(def);
        index
    }

    /// Sets the meaning of type declaration `index`.
    pub fn set_type_def(&mut self, index: u32, target: crate::types::RtType) {
        self.types[index as usize].target = target;
    }

    /// Fills place `index` in the table of conversions.
    pub fn set_coercion(&mut self, index: u32, coercion: Coercion) {
        self.coercions[index as usize] = coercion;
    }

    /// Adds an operation to the table, for [`NodeKind::Operation`] to
    /// call, and returns its identifier.
    ///
    /// # Panics
    ///
    /// If the table has `u32::MAX` operations.
    pub fn add_operation(&mut self, operation: Operation) -> OpId {
        let id = OpId(u32::try_from(self.operations.len()).expect("fewer than 2 ** 32 operations"));
        self.operations.push(operation);
        id
    }

    /// The operation `id` identifies in the table.
    pub fn operation(&self, id: OpId) -> &Operation {
        &self.operations[id.index()]
    }

    /// How many bodies there are.
    pub fn body_count(&self) -> usize {
        self.bodies.len()
    }

    /// Records how the function whose body is `body` is called, for tests
    /// of its type.
    pub fn set_shape(&mut self, body: BodyId, shape: Arc<CallShape>) {
        self.bodies[body.index()].shape = Some(shape);
    }

    /// The body cannot know all its parameter types until instantiated.
    pub fn set_generic_inputs(&mut self, body: BodyId) {
        self.bodies[body.index()].generic_inputs = true;
    }

    /// Records the types of positional arguments for a host call.
    pub fn set_host_params(&mut self, body: BodyId, params: Vec<crate::types::RtType>) {
        self.set_host_signature(body, params, None, false);
    }

    /// Records the types for calling this body from a host and checking
    /// it when a host supplies it as a callback. A generic parameter that
    /// couldn't be lowered needs the signature of the specific instance.
    pub fn set_host_signature(
        &mut self,
        body: BodyId,
        mut params: Vec<crate::types::RtType>,
        result: Option<crate::types::RtType>,
        needs_instance: bool,
    ) {
        let body = &mut self.bodies[body.index()];
        body.has_host_result = result.is_some();
        params.extend(result);
        body.host_types = params.into();
        body.needs_instance = needs_instance;
    }

    /// Records how each argument a host supplies to the function whose
    /// body is `body` is converted: see [`Body::host_coercions`].
    pub fn set_host_coercions(&mut self, body: BodyId, coercions: Vec<Option<Arc<Coercion>>>) {
        self.bodies[body.index()].host_coercions = coercions;
    }

    /// Makes the current body a lambda that changes its caller's
    /// bindings: see [`NodeKind::CallInPlace`].
    pub fn set_stateful(&mut self) {
        let body = self.current_body();
        self.bodies[body.index()].stateful = true;
    }

    /// The bodies open inside body `body`, innermost last, closed so that
    /// nodes are added to `body` until [`reopen`](Self::reopen) opens them
    /// again. A function's body is built in the body it is defined in, even
    /// when the checker first meets it deeper inside.
    ///
    /// # Panics
    ///
    /// If `body` is not open.
    pub fn suspend_to(&mut self, body: BodyId) -> Vec<BodyId> {
        let at = self
            .open
            .iter()
            .position(|open| *open == body)
            .expect("the body is open");
        self.open.split_off(at + 1)
    }

    /// Opens again the bodies [`suspend_to`](Self::suspend_to) closed.
    pub fn reopen(&mut self, bodies: Vec<BodyId>) {
        let reopened = !bodies.is_empty();
        self.open.extend(bodies);
        if reopened {
            self.log_open();
        }
    }

    /// The bodies open, outermost first.
    pub fn open_bodies(&self) -> &[BodyId] {
        &self.open
    }

    /// Ends the current body, so that nodes are added to the one around it
    /// again, and returns it.
    ///
    /// # Panics
    ///
    /// If the current body is a fragment's root.
    pub fn end_body(&mut self) -> BodyId {
        assert!(self.open.len() > 1, "a root body cannot be ended");
        self.open.pop().expect("checked above")
    }

    /// The finished program, whose value is `root`'s, and whose entry is
    /// the fragment `root` is a node of. Each fragment's nodes and bodies
    /// are numbered from zero, in the order they were added.
    ///
    /// # Panics
    ///
    /// If `root` is not a node of a fragment's root body, or a body is
    /// still open, or a global is a slot of a fragment built apart.
    pub fn finish(self, root: NodeId) -> Program {
        self.finish_linked(root, Vec::new())
    }

    /// Whether [`finish_apart`](Self::finish_apart) can finish it: whether
    /// it built one fragment, whose globals are all slots of fragments
    /// built apart from it.
    pub fn builds_apart(&self) -> bool {
        self.roots.len() == 1 && self.globals.iter().all(|global| global.external)
    }

    /// The finished fragment of a builder that built one, as a definition
    /// checked alone is built, to be linked into a program built apart
    /// from it: see [`finish_linked`](Self::finish_linked). Its globals
    /// are those [`external_global`](Self::external_global) made, which
    /// it reads by their numbers here, from zero in the order they were
    /// made, and which a program it is linked into gives globals of its
    /// own. `root` is a node of its root body, as for
    /// [`finish`](Self::finish).
    ///
    /// `None` if it built more than one fragment, or made a global that is
    /// a slot of one of them, which only a program of its own can have.
    ///
    /// # Panics
    ///
    /// As [`finish`](Self::finish) does.
    pub fn finish_apart(mut self, root: NodeId) -> Option<Part> {
        if !self.builds_apart() {
            return None;
        }
        let globals = std::mem::take(&mut self.globals).len();
        let needs_message = self.needs_message();
        let Program {
            mut fragments,
            coercions,
            types,
            operations,
            ..
        } = self.finish(root);
        Some(Part {
            fragment: fragments.pop()?,
            needs_message,
            globals,
            coercions,
            types,
            operations,
        })
    }

    /// The finished program, as [`finish`](Self::finish) gives it, linked
    /// with `linked`: for each global made by
    /// [`external_global`](Self::external_global), in order, the fragment
    /// it is a slot of, built apart and finished, the slot, and the
    /// program's global that each of the fragment's globals is. Each is a
    /// fragment of the program, after this builder's, and reads the
    /// program's globals through its links: see [`Program::linked`]. Each
    /// refers to type declarations and conversions by their places in this
    /// builder's tables: one built with tables of its own is given
    /// renumbered, as [`Fragment::retabled`] renumbers it.
    ///
    /// One fragment, the same [`Arc`], given for several globals, as a
    /// part whose root holds several slots that others read is, is one
    /// fragment of the program, with each of those slots a global of it,
    /// so that its root body runs at most once. It is given with the same
    /// links each time.
    ///
    /// # Panics
    ///
    /// As [`finish`](Self::finish) does, and if `linked` does not give a
    /// fragment for each such global.
    pub fn finish_linked(mut self, root: NodeId, linked: Vec<Linked>) -> Program {
        assert_eq!(self.open.len(), 1, "every body must be ended");
        debug_assert_eq!(self.trials, 0, "every checkpoint is gone back to or kept");
        let root_body = self.node_bodies[root.0 as usize];
        assert_eq!(
            self.root_of(root_body),
            root_body,
            "root must be a node of a fragment's root body"
        );
        // A thunk fixes its arguments even when no module asks about
        // them. Importing inspect must never change its identity.
        let (signatures, mut fixed) = self.take_signatures();
        self.find_captures(root, &fixed);
        for body in &mut self.bodies {
            body.fails = body
                .initializers
                .iter()
                .map(|node| self.fails[node.0 as usize])
                .collect();
            if !self.steps.is_empty() {
                body.steps = (0_u32..)
                    .zip(&body.initializers)
                    .filter(|(_, node)| self.steps.contains(node))
                    .map(|(index, _)| index)
                    .collect();
            }
        }
        // Each node's and body's number in its fragment. A builder of one
        // fragment, as a definition checked alone has, numbers them so
        // already.
        let one = self.roots.len() == 1;
        let mut counts = vec![(0_u32, 0_u32); self.roots.len()];
        let (local_bodies, local_nodes): (Vec<u32>, Vec<u32>) = if one {
            counts[0] = (
                u32::try_from(self.node_bodies.len()).expect("fewer than 2 ** 32 nodes"),
                u32::try_from(self.bodies.len()).expect("fewer than 2 ** 32 bodies"),
            );
            (Vec::new(), Vec::new())
        } else {
            let bodies = self
                .fragments
                .iter()
                .map(|fragment| {
                    let count = &mut counts[*fragment as usize].1;
                    *count += 1;
                    *count - 1
                })
                .collect();
            let nodes = self
                .node_bodies
                .iter()
                .map(|body| {
                    let count = &mut counts[self.fragments[body.index()] as usize].0;
                    *count += 1;
                    *count - 1
                })
                .collect();
            (bodies, nodes)
        };
        let node = |id: NodeId| {
            if one {
                id
            } else {
                NodeId(local_nodes[id.0 as usize])
            }
        };
        let body = |id: BodyId| {
            if one {
                id
            } else {
                BodyId(local_bodies[id.index()])
            }
        };
        let fragment_of = |id: BodyId| FragmentId(self.fragments[id.index()]);
        let mut fragments: Vec<Fragment> = counts
            .iter()
            .map(|(_, bodies)| Fragment {
                nodes: Vec::new(),
                bodies: Vec::with_capacity(*bodies as usize),
                fails: Vec::new(),
                properties: Vec::new(),
                signatures: Vec::new(),
            })
            .collect();
        for (owner, signature) in signatures {
            let info =
                signatures::InspectedBody::new(signature, fixed.remove(&owner).unwrap_or_default());
            fragments[fragment_of(owner).index()]
                .signatures
                .push((body(owner), info));
        }
        for (owner, properties) in std::mem::take(&mut self.properties) {
            let properties = Arc::new(DefinitionProperties {
                keys: properties.keys.clone(),
                declarations: properties.declarations.clone(),
                values: body(properties.values),
            });
            fragments[fragment_of(owner).index()]
                .properties
                .push((body(owner), properties));
        }
        // Nested definitions finish before their enclosing bodies.
        for fragment in &mut fragments {
            fragment
                .signatures
                .sort_unstable_by_key(|(body, _)| body.index());
            fragment
                .properties
                .sort_unstable_by_key(|(body, _)| body.index());
        }
        // A chunk at a time, each let go once its nodes are moved; each
        // fragment's nodes are made room for when the first is moved, so
        // that the room can be what chunks before it let go.
        let owners = self.node_bodies.iter().zip(self.fails);
        let mut specialization_fragments = HashMap::new();
        for (index, (mut made, (owner, fails))) in
            self.nodes.into_iter().flatten().zip(owners).enumerate()
        {
            let fragment = fragment_of(*owner);
            if !one {
                if let NodeKind::Specialize { body: instance, .. } = &made.kind {
                    let home = fragment_of(*instance);
                    if home != fragment {
                        specialization_fragments
                            .insert((fragment, NodeId(local_nodes[index])), home);
                    }
                }
                made.kind.renumber(&node, &body);
            }
            let into = &mut fragments[fragment.index()];
            if into.nodes.capacity() == 0 {
                let count = counts[fragment.index()].0 as usize;
                into.nodes.reserve_exact(count);
                into.fails.reserve_exact(count);
            }
            into.nodes.push(made);
            into.fails.push(fails);
        }
        for made in self.bodies.iter_mut().filter(|_| !one) {
            for initializer in &mut made.initializers {
                *initializer = node(*initializer);
            }
            made.entry_node = made.entry_node.map(node);
            made.instance_of = made.instance_of.map(body);
            for instance in &mut made.instances {
                *instance = body(*instance);
            }
        }
        let (root, message) = (
            node(root),
            self.message
                .map(|message| (fragment_of(message), body(message))),
        );
        let debug_body = self.debug_body.map(|id| (fragment_of(id), body(id)));
        // What each node was is no longer needed: let it go before the
        // bodies are moved, so as not to hold both.
        drop(local_bodies);
        drop(local_nodes);
        drop(self.node_bodies);
        for (index, made) in self.bodies.into_iter().enumerate() {
            fragments[self.fragments[index] as usize].bodies.push(made);
        }
        let fragment_of = |id: BodyId| FragmentId(self.fragments[id.index()]);
        let mut fragments: Vec<Arc<Fragment>> = fragments.into_iter().map(Arc::new).collect();
        let mut fragment_globals = vec![Vec::new(); fragments.len()];
        let mut links: Vec<Box<[GlobalId]>> = vec![Box::default(); fragments.len()];
        let mut linked = linked.into_iter();
        // A fragment given for several globals is linked once, so that its
        // root body runs once, however many of its slots are read.
        let mut linked_at: HashMap<*const Fragment, FragmentId> = HashMap::new();
        let globals: Vec<Global> = self
            .globals
            .iter()
            .enumerate()
            .map(|(index, made)| {
                let (fragment, slot) = if made.external {
                    let Linked {
                        fragment,
                        slot,
                        links: its,
                    } = linked
                        .next()
                        .expect("a fragment is given for each global built apart");
                    let id = *linked_at.entry(Arc::as_ptr(&fragment)).or_insert_with(|| {
                        fragments.push(fragment);
                        fragment_globals.push(Vec::new());
                        links.push(its.clone());
                        FragmentId(
                            u32::try_from(fragments.len() - 1)
                                .expect("fewer than 2 ** 32 fragments"),
                        )
                    });
                    debug_assert_eq!(
                        links[id.index()],
                        its,
                        "a fragment linked for several globals has one set of links"
                    );
                    (id, slot)
                } else {
                    (fragment_of(made.root), made.slot)
                };
                fragment_globals[fragment.index()].push((
                    GlobalId(u32::try_from(index).expect("fewer than 2 ** 32 globals")),
                    slot,
                ));
                Global { fragment, slot }
            })
            .collect();
        assert!(
            linked.next().is_none(),
            "a fragment is given only for each global built apart"
        );
        debug_assert!(
            links
                .iter()
                .flatten()
                .all(|global| global.index() < globals.len()),
            "a fragment built apart is linked to globals of the program"
        );
        Program {
            fragments,
            fragment_globals,
            links,
            entry: fragment_of(root_body),
            root,
            specialization_fragments,
            globals,
            listed: Box::default(),
            coercions: self.coercions,
            types: self.types,
            data_constructors: Box::default(),
            operations: self.operations,
            pure_operation: None,
            error_family: self.error_family,
            message,
            debug_body,
            library: Library::default(),
            inspected_types: None,
        }
    }

    /// Lists the slots each part of each body's code can read.
    ///
    /// A loop in a body reads what its body reads from outside, and so does
    /// a reference to a function, so a body is done after the bodies inside
    /// it. A body is begun after the body around it, so going through the
    /// bodies from the last begun to the first does that. Functions can
    /// refer to each other in any order, so the search is repeated until
    /// it finds nothing more: the slots found only grow, so it ends.
    fn find_captures(&mut self, root: NodeId, fixed: &signatures::Fixed) {
        let mut entries = vec![None; self.bodies.len()];
        entries[self.node_bodies[root.0 as usize].index()] = Some(root);
        let mut functions = false;
        for node in self.nodes.iter().flatten() {
            match &node.kind {
                NodeKind::Loop(node) => entries[node.body.index()] = Some(node.control),
                NodeKind::Closure { .. } => functions = true,
                _ => {}
            }
        }
        for (index, body) in self.bodies.iter().enumerate() {
            if let Some(entry) = body.entry_node {
                entries[index] = Some(entry);
            }
        }
        // When each node was last visited, to visit each once per walk:
        // code is a graph, in which a node can have several users.
        let mut visited = vec![0_u32; self.node_bodies.len()];
        let mut walk = 0;
        loop {
            let mut changed = false;
            // Whether anything read what a body not done yet in this pass
            // reads. If nothing did, each body was done after every body
            // whose reads it read, so this pass found them all.
            let mut early = false;
            for index in (0..self.bodies.len()).rev() {
                let mut captures = Vec::with_capacity(self.bodies[index].initializers.len());
                for initializer in self.bodies[index].initializers.clone() {
                    walk += 1;
                    captures.push(self.reads(initializer, index, (walk, &mut visited), &mut early));
                }
                let entry = match entries[index] {
                    Some(entry) => {
                        walk += 1;
                        self.reads(entry, index, (walk, &mut visited), &mut early)
                    }
                    // A body whose loop was not kept, which never runs, or
                    // the root of a fragment other than the entry, whose
                    // slots are read only through globals.
                    None => Box::default(),
                };
                let mut outer: Vec<SlotRef> = captures
                    .iter()
                    .chain(std::iter::once(&entry))
                    .flat_map(|captures| captures.iter())
                    .filter_map(|slot| {
                        Some(SlotRef {
                            up: slot.up.checked_sub(1)?,
                            slot: slot.slot,
                        })
                    })
                    .collect();
                // A lambda checked at each call, and each of its instances,
                // read what any instance reads: a value of the lambda holds
                // them for whichever instance a call runs. Instances are
                // begun after their lambda, so are done before it here,
                // and the search repeats until nothing changes.
                let body = &self.bodies[index];
                if let Some(lambda) = body.instance_of {
                    // Its lambda is begun before it, so is not done yet.
                    early = true;
                    outer.extend(self.bodies[lambda.index()].outer.iter());
                }
                for instance in &body.instances {
                    outer.extend(self.bodies[instance.index()].outer.iter());
                }
                if !fixed.is_empty()
                    && let Some(args) = fixed.get(&BodyId::new(index))
                {
                    outer.extend(args.iter().map(|(_, slot)| SlotRef::local(*slot)));
                }
                outer.sort_unstable();
                outer.dedup();
                let body = &mut self.bodies[index];
                changed |= *body.outer != *outer;
                body.captures = captures;
                body.entry = entry;
                body.outer = outer.into();
            }
            if !functions || !changed || !early {
                break;
            }
        }
    }

    /// The slots the code from `node`, of body `current`, can read, sorted.
    /// Every body inside `node`'s has had its captures found. `walk`
    /// numbers this walk, and `visited` records the walk each node was
    /// last visited in. Sets `early` if it read what a function of a body
    /// not after `current` reads, which may not be found yet.
    fn reads(
        &self,
        node: NodeId,
        current: usize,
        (walk, visited): (u32, &mut [u32]),
        early: &mut bool,
    ) -> Box<[SlotRef]> {
        let mut slots = Vec::new();
        let mut stack = vec![node];
        while let Some(node) = stack.pop() {
            let seen = &mut visited[node.0 as usize];
            if *seen == walk {
                continue;
            }
            *seen = walk;
            let kind = &self.node(node).kind;
            match kind {
                NodeKind::Load(slot) | NodeKind::Bind(_, slot) => slots.push(*slot),
                NodeKind::Object(object) => {
                    slots.extend(object.fields.iter().filter_map(|source| match source {
                        FieldSource::Slot(slot) => Some(*slot),
                        FieldSource::Spread { .. } => None,
                    }));
                    slots.extend(object.dynamic.iter().filter_map(|dynamic| match dynamic {
                        Dynamic::Entry { value, .. } => Some(*value),
                        Dynamic::Spread { .. } => None,
                    }));
                    slots.extend(object.definitions().iter().filter_map(
                        |(_, source)| match source {
                            DefinitionSource::Slot(slot) => Some(*slot),
                            DefinitionSource::Spread(_) => None,
                        },
                    ));
                }
                NodeKind::List(list) => {
                    slots.extend(list.items.iter().filter_map(|source| match source {
                        ListSource::Slot(slot) => Some(*slot),
                        ListSource::Spread(_) => None,
                    }));
                }
                NodeKind::Loop(node) => {
                    slots.extend(&node.initial);
                    slots.extend(&self.bodies[node.body.index()].outer);
                }
                NodeKind::Closure { body, up, this, .. } => {
                    // A body not after the one being done is not done yet
                    // in this pass.
                    *early |= body.index() <= current;
                    slots.extend(self.bodies[body.index()].outer.iter().map(|slot| SlotRef {
                        up: slot.up + up,
                        slot: slot.slot,
                    }));
                    slots.extend(this);
                }
                NodeKind::Try(node) => {
                    for body in std::iter::once(node.body).chain(node.catch) {
                        slots.extend(&self.bodies[body.index()].outer);
                    }
                }
                NodeKind::Call { args, .. } => slots.extend(args.iter().flatten()),
                NodeKind::CallInPlace { args, state, .. } => {
                    slots.extend(args.iter().flatten());
                    slots.push(*state);
                }
                NodeKind::Operation { inputs, .. } => slots.extend(inputs),
                _ => {}
            }
            stack.extend(kind.operands());
        }
        slots.sort_unstable();
        slots.dedup();
        slots.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gcsl2_diagnostics::{SourceMap, TextRange};

    #[test]
    fn float_detection_visits_shared_branches_and_only_follows_a_given_table() {
        let mut builder = ProgramBuilder::new();
        let index = builder.reserve_coercion();
        let recursive = Coercion::Recursive(index);
        builder.set_coercion(
            index,
            Coercion::Union(vec![recursive.clone(), Coercion::Float]),
        );
        let span = Span::new(SourceMap::new().add("test", ""), TextRange::default());
        let root = builder.add(NodeKind::Unreachable, span);
        let program = builder.finish(root);
        let mut plan = Arc::new(recursive);
        for _ in 0..24 {
            plan = Arc::new(Coercion::Tuple(vec![Some(plan.clone()), Some(plan)]));
        }
        assert!(!plan.converts_to_float(None));
        assert!(plan.converts_to_float(Some(&program)));
    }

    #[test]
    fn retabling_preserves_shared_conversions_and_uses_the_current_table() {
        let child = Arc::new(Coercion::Recursive(0));
        let plan = Coercion::Tuple(vec![Some(Arc::clone(&child)), Some(child)]);
        for number in [7, 11] {
            let Coercion::Tuple(items) = plan.retabled(&[], &[number]) else {
                panic!("a tuple conversion");
            };
            let first = items[0].as_ref().expect("the first item");
            assert!(Arc::ptr_eq(
                first,
                items[1].as_ref().expect("the second item")
            ));
            assert!(matches!(**first, Coercion::Recursive(i) if i == number));
        }
    }

    /// Every direct operand moves exactly once. The evaluator also
    /// consumes the same sequence backwards to put work on its stack.
    fn relocate(mut kind: NodeKind, operands: &[NodeId]) -> NodeKind {
        let node = |id: NodeId| NodeId(id.0 + 10);
        assert!(kind.operands().eq(operands.iter().copied()));
        kind.renumber(&node, &|id| BodyId(id.0 + 20));
        assert!(kind.operands().eq(operands.iter().copied().map(node)));
        assert!(
            kind.operands()
                .rev()
                .eq(operands.iter().rev().copied().map(node))
        );
        kind
    }

    #[test]
    fn relocation_keeps_the_order_of_operand_groups_and_optional_inputs() {
        let [a, b, c, d] = [1, 2, 3, 4].map(NodeId);
        relocate(
            NodeKind::Object(ObjectNode {
                shape: Arc::new(Shape::new([])),
                spreads: vec![a, b],
                fields: vec![],
                keys: Box::new([c, d]),
                dynamic: vec![],
                definitions: None,
            }),
            &[a, b, c, d],
        );
        relocate(
            NodeKind::Report(Box::new(ReportNode {
                condition: "x == y".into(),
                texts: vec!["x".into(), "y".into()],
                shown: vec![a, b],
                compares: true,
                message: Some(c),
            })),
            &[c, a, b],
        );
        relocate(
            NodeKind::Contains {
                kind: ContainsKind::Item,
                negate: false,
                needle: a,
                haystack: b,
                by: Some(Box::new(EqualBy {
                    project: c,
                    tests: Arc::from([]),
                })),
                keys: None,
            },
            &[a, b, c],
        );
        relocate(NodeKind::Throw(a, None), &[a]);
        relocate(NodeKind::Throw(a, Some(b)), &[a, b]);
    }

    #[test]
    fn relocation_moves_loop_control_without_making_it_an_operand() {
        let kind = NodeKind::Loop(Box::new(LoopNode {
            iterate: Iterate::Pull { positions: false },
            iterable: Some(NodeId(1)),
            pull: Some(NodeId(2)),
            body: BodyId(4),
            initial: vec![],
            control: NodeId(3),
            exits: vec![],
            collect: false,
            returns: false,
            keys: None,
        }));
        let NodeKind::Loop(moved) = relocate(kind, &[NodeId(1), NodeId(2)]) else {
            unreachable!()
        };
        assert_eq!(moved.control, NodeId(13));
        assert_eq!(moved.body, BodyId(24));
    }

    #[test]
    fn relocating_a_fragment_preserves_lazy_branches_and_code_identity() {
        let span = Span::new(SourceMap::new().add("test", ""), TextRange::default());
        let build = |move_fragment: bool, fallback: bool| {
            let mut builder = ProgramBuilder::new();
            if move_fragment {
                // Shift both node and body numbers before adding the entry.
                builder.add(NodeKind::Unreachable, span);
                let entry = builder.begin_fragment();
                builder.open_only(vec![entry]);
            }
            let body = builder.begin_body(0);
            let value = builder.add(NodeKind::Const(Value::Bool(true)), span);
            let dead = builder.add(NodeKind::Unreachable, span);
            let guard = builder.add(NodeKind::Const(Value::Bool(false)), span);
            let choose = builder.add(
                NodeKind::Match {
                    scrutinee: value,
                    tests: vec![ArmTest::Guard(0), ArmTest::Any],
                    arms: vec![dead, value],
                    guards: vec![guard],
                },
                span,
            );
            builder.set_entry(body, choose);
            builder.end_body();
            let catch = builder.begin_body(1);
            let result = builder.add(NodeKind::Const(Value::Bool(fallback)), span);
            builder.set_entry(catch, result);
            builder.end_body();
            let root = builder.add(
                NodeKind::Try(Box::new(TryNode {
                    body,
                    catch: Some(catch),
                })),
                span,
            );
            let program = Arc::new(builder.finish(root));
            let code = program.fragment(program.entry());
            assert!(code.node(program.root()).kind.operands().next().is_none());
            let choose = code.body(BodyId(1)).entry_node().unwrap();
            assert!(
                code.node(choose)
                    .kind
                    .operands()
                    .eq([0, 1, 0, 2].map(NodeId))
            );
            assert!(matches!(
                crate::evaluate(program.clone()),
                Ok(Value::Bool(true))
            ));
            crate::CodeIdentities::new(program).entry_hash()
        };
        let original = build(false, false);
        assert_eq!(original, build(true, false));
        // The unentered catch still contributes to the program's identity.
        assert_ne!(original, build(true, true));
    }
}
