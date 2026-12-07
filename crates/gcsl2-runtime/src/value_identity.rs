//! Fingerprints of recipes and of the contents a request has prepared.
//!
//! Every value computed keeps the fingerprint of how it was made, found
//! just before its recipe is taken to compute it: from the identity of its
//! code and the fingerprints of its inputs, which were kept the same way
//! before it. So finding one is a hash of a few fingerprints, and the code's
//! identity, which is found once for each piece of code and kept where any
//! thread can read it without a lock.
//!
//! A fingerprint is portable unless it is local to its graph (see
//! [`crate::identity::is_local`]): the same program loaded again, in this
//! process or another, gives a portable fingerprint to the same value. A
//! value made by ordered code has one of its own, and a value made by code
//! that calls an operation a host answers has one made with the graph's
//! token: both are local.

use std::hash::{BuildHasher, RandomState};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::identity::{CodeIdentities, Fingerprint, Hash};
use crate::int::Int;
use crate::ir::{BodyId, FragmentId, NodeKind, Program, Slot};
use crate::key::Key;
use crate::lazy::{Lazy, Made, State, StateGuard};
use crate::operation::Need;
use crate::value::{Function, Mark, Value};

/// The version of the encoding of values, after the tag `v`: see
/// [`Recipe::new`].
const VERSION: u8 = 2;

/// For each body, once a slot of it has been needed, the identity of each
/// slot's recipe: see [`ValueIdentities::recipe_code`].
type Bodies = Box<[OnceLock<Box<[OnceLock<Hash>]>>]>;

/// The program-specific part of a fingerprint is shared by its graph.
pub(crate) struct ValueIdentities {
    program: Arc<Program>,
    code: Mutex<CodeIdentities>,
    /// For each fragment, once one of its slots has been needed, its
    /// bodies' recipes' identities.
    recipes: Box<[OnceLock<Bodies>]>,
    /// The graph's token: random, and local. It goes into the identity of
    /// whatever is made by code a host answers, and of each value made by
    /// ordered code.
    token: Hash,
    /// How many values made by ordered code have been given one.
    unique: AtomicU64,
}

/// How many graphs this process has made, so that each has a number.
static GRAPHS: AtomicU64 = AtomicU64::new(0);

/// The data of a value followed by the fingerprints of its inputs or parts.
struct Recipe {
    hash: Fingerprint,
    inputs: Vec<(Lazy, Need)>,
}

#[allow(
    clippy::large_enum_variant,
    reason = "a recipe is read once and at once, and its fingerprint gathers inline"
)]
enum Source {
    Known(Hash),
    Read(Recipe),
}

struct Frame {
    hash: Fingerprint,
    next: std::vec::IntoIter<(Lazy, Need)>,
    cache: Option<(Lazy, Need)>,
}

impl Frame {
    fn new(recipe: Recipe, cache: Option<(Lazy, Need)>) -> Self {
        Self {
            hash: recipe.hash,
            next: recipe.inputs.into_iter(),
            cache,
        }
    }
}

impl Recipe {
    fn new(tag: u8) -> Self {
        let mut hash = Fingerprint::new();
        // A separate encoding from the fingerprint of checked code.
        hash.write(&[b'v', VERSION, tag]);
        Self {
            hash,
            inputs: Vec::new(),
        }
    }

    fn count(&mut self, count: usize) {
        self.hash.write(&(count as u64).to_le_bytes());
    }

    fn text(&mut self, bytes: &[u8]) {
        self.count(bytes.len());
        self.hash.write(bytes);
    }

    fn integer(&mut self, value: &Int) {
        if let Some(small) = value.to_i64() {
            self.hash.write(&[0]);
            self.hash.write(&small.to_le_bytes());
        } else {
            self.hash.write(&[1]);
            self.text(value.to_string().as_bytes());
        }
    }

    fn input(&mut self, value: &Lazy) {
        self.inputs.push((value.clone(), Need::Lazy));
    }

    fn optional(&mut self, value: Option<&Lazy>) {
        self.hash.write(&[u8::from(value.is_some())]);
        if let Some(value) = value {
            self.input(value);
        }
    }
}

impl ValueIdentities {
    pub(crate) fn new(program: Arc<Program>) -> Self {
        let number = GRAPHS.fetch_add(1, Ordering::Relaxed);
        // Random for each process, so that no other process's graph has it.
        let random = RandomState::new();
        let mut token = Fingerprint::new();
        token.write(b"graph");
        for part in [number, random.hash_one(number), random.hash_one(!number)] {
            token.write(&part.to_le_bytes());
        }
        token.make_local();
        let token = token.finish();
        Self {
            code: Mutex::new(CodeIdentities::for_values(program.clone(), token)),
            recipes: (0..program.fragment_count())
                .map(|_| OnceLock::new())
                .collect(),
            program,
            token,
            unique: AtomicU64::new(0),
        }
    }

    fn code(&self) -> std::sync::MutexGuard<'_, CodeIdentities> {
        self.code.lock().expect("code fingerprinting did not panic")
    }

    /// The identity of the code of slot `slot`'s recipe, found the first
    /// time and then read without a lock.
    fn recipe_code(&self, fragment: FragmentId, body: BodyId, slot: Slot) -> Hash {
        let code = self.program.fragment(fragment);
        let bodies = self.recipes[fragment.index()]
            .get_or_init(|| (0..code.body_count()).map(|_| OnceLock::new()).collect());
        let slots = bodies[body.index()].get_or_init(|| {
            (0..code.body(body).slot_count())
                .map(|_| OnceLock::new())
                .collect()
        });
        *slots[slot.index()].get_or_init(|| self.code().recipe_hash(fragment, body, slot))
    }

    /// Whether the value `state` makes comes from running something
    /// ordered. Its code and inputs then do not identify it: two runs of
    /// the same code with the same inputs can give different values, as
    /// two calls that read a line do.
    fn ordered(&self, state: &State) -> bool {
        match state {
            State::Pending {
                fragment,
                body,
                slot,
                ..
            } => self.program.fragment(*fragment).body(*body).is_step(*slot),
            State::Call { function, .. } => self.calls_ordered(function),
            State::HostCall { callable, .. } => {
                match callable.as_ref().and_then(Lazy::computed) {
                    Some(Value::Function(function)) => self.calls_ordered(function),
                    // Not known before it is computed, so taken to be.
                    _ => true,
                }
            }
            State::Operation { op, .. } => self.program.operation(*op).ordered,
            _ => false,
        }
    }

    /// Whether calling `function` can run something ordered.
    fn calls_ordered(&self, function: &Function) -> bool {
        let (fragment, body) = function.body();
        self.program
            .fragment(fragment)
            .body(body)
            .shape()
            .is_none_or(|shape| shape.ordered)
    }

    /// An identity no other value has, local to the graph: of one made by
    /// ordered code.
    fn unique(&self) -> Hash {
        let mut hash = Fingerprint::new();
        hash.write(&[b'v', VERSION, b'u']);
        hash.write_hash(&self.token);
        let made = self.unique.fetch_add(1, Ordering::Relaxed);
        hash.write(&made.to_le_bytes());
        hash.finish()
    }

    /// Keeps a value's fingerprint before running work takes the recipe
    /// away.
    pub(crate) fn remember(&self, value: &Lazy, state: &mut StateGuard<'_>) {
        if let Made::Hash(_) = state.made() {
            return;
        }
        let hash = if self.ordered(state) {
            self.unique()
        } else if let State::Pending {
            fragment,
            body,
            slot,
            env,
        } = &**state
        {
            let mut recipe = self.slot_prefix(*fragment, *body, *slot, env.len());
            for input in env.iter() {
                let hash = self.of(input, Need::Lazy).expect("an input has an origin");
                recipe.hash.write_hash(&hash);
            }
            self.walk(recipe)
        } else {
            self.walk(self.origin(value, state))
        };
        *state.made() = Made::Hash(hash);
    }

    pub(crate) fn of(&self, value: &Lazy, need: Need) -> Option<Hash> {
        Some(match self.source(value, need)? {
            Source::Known(hash) => hash,
            Source::Read(recipe) => value.keep_fingerprint(need, self.walk(recipe)),
        })
    }

    pub(crate) fn callable(&self, function: &Function) -> Hash {
        let mut recipe = Recipe::new(b'f');
        self.function(&mut recipe, function);
        self.walk(recipe)
    }

    fn walk(&self, recipe: Recipe) -> Hash {
        let mut current = Frame::new(recipe, None);
        let mut stack = Vec::new();
        loop {
            if let Some((child, need)) = current.next.next() {
                match self
                    .source(&child, need)
                    .expect("the requested part was prepared")
                {
                    Source::Known(hash) => current.hash.write_hash(&hash),
                    Source::Read(recipe) => {
                        stack.push(current);
                        current = Frame::new(recipe, Some((child, need)));
                    }
                }
            } else {
                let mut hash = current.hash.finish();
                if let Some((value, need)) = current.cache {
                    hash = value.keep_fingerprint(need, hash);
                }
                let Some(parent) = stack.pop() else {
                    return hash;
                };
                current = parent;
                current.hash.write_hash(&hash);
            }
        }
    }

    fn source(&self, value: &Lazy, need: Need) -> Option<Source> {
        if need == Need::Lazy {
            let mut state = value.lock();
            if let Made::Hash(hash) = state.made() {
                return Some(Source::Known(*hash));
            }
            if self.ordered(&state) {
                let hash = self.unique();
                *state.made() = Made::Hash(hash);
                return Some(Source::Known(hash));
            }
            return Some(Source::Read(self.origin(value, &state)));
        }
        if let Some(hash) = value.fingerprint(need) {
            return Some(Source::Known(hash));
        }
        Some(Source::Read(self.contents(value.computed()?, need)))
    }

    fn entry(&self) -> Recipe {
        let root = self
            .program
            .fragment(self.program.entry())
            .node(self.program.root());
        if let NodeKind::Const(value) = &root.kind {
            return self.contents(value, Need::Look);
        }
        let mut recipe = Recipe::new(b'E');
        recipe.hash.write_hash(&self.code().entry_hash());
        recipe
    }

    fn slot_prefix(&self, fragment: FragmentId, body: BodyId, slot: Slot, inputs: usize) -> Recipe {
        let code = self.program.fragment(fragment);
        let initializer = code
            .body(body)
            .initializer(slot)
            .expect("a pending slot has code");
        if let NodeKind::Const(value) = &code.node(initializer).kind {
            return self.contents(value, Need::Look);
        }
        let mut recipe = Recipe::new(b'P');
        recipe
            .hash
            .write_hash(&self.recipe_code(fragment, body, slot));
        recipe.count(inputs);
        recipe
    }

    fn origin(&self, value: &Lazy, state: &State) -> Recipe {
        match state {
            State::Entry => self.entry(),
            State::Pending {
                fragment,
                body,
                slot,
                env,
            } => {
                let mut recipe = self.slot_prefix(*fragment, *body, *slot, env.len());
                recipe
                    .inputs
                    .extend(env.iter().cloned().map(|input| (input, Need::Lazy)));
                recipe
            }
            State::Coerce {
                source, coercion, ..
            } => {
                let mut recipe = Recipe::new(b'C');
                recipe.hash.write_hash(&self.code().coercion_hash(coercion));
                recipe.input(source.as_ref().expect("a conversion has its source"));
                recipe
            }
            State::Call {
                function, inputs, ..
            } => {
                let mut recipe = Recipe::new(b'F');
                self.function(&mut recipe, function);
                recipe.count(inputs.len());
                for input in inputs {
                    recipe.optional(input.as_ref());
                }
                recipe
            }
            State::HostCall { callable, args, .. } => {
                let mut recipe = Recipe::new(b'H');
                recipe.input(callable.as_ref().expect("a host call has its callable"));
                recipe.count(args.len());
                for (arg, ty) in args {
                    recipe.hash.write_hash(&self.code().type_hash(ty));
                    recipe.input(arg);
                }
                recipe
            }
            State::Bind { source, object, .. } => {
                let mut recipe = Recipe::new(b'B');
                recipe.input(source.as_ref().expect("a binding has its source"));
                recipe.input(object);
                recipe
            }
            State::Operation { op, args, .. } => {
                let mut recipe = Recipe::new(b'O');
                recipe.text(self.program.operation(*op).name.as_bytes());
                // What the host answers can differ in another load.
                if self.program.operation_needs_host(*op) {
                    recipe.hash.write_hash(&self.token);
                }
                recipe.count(args.len());
                for arg in args {
                    recipe.input(&arg.0);
                }
                recipe
            }
            State::Done => self.contents(
                value.computed().expect("a done value has contents"),
                Need::Look,
            ),
            State::Running { .. }
            | State::Suspended { .. }
            | State::Failed(_)
            | State::Refused(_) => {
                unreachable!("the evaluator saves the value's fingerprint before taking its recipe")
            }
        }
    }

    fn contents(&self, mut value: &Value, need: Need) -> Recipe {
        let part = match need {
            Need::Lazy | Need::Look => Need::Lazy,
            Need::Complete => Need::Complete,
            Need::Parts(part) => *part,
        };
        let mut recipe = Recipe::new(b'=');
        while let Value::Marked(marked) = value {
            recipe.hash.write(b"m");
            self.mark(&mut recipe, &marked.mark);
            value = &marked.value;
        }
        match value {
            Value::Int(value) => {
                recipe.hash.write(b"i");
                recipe.integer(value);
            }
            Value::Float(value) => {
                recipe.hash.write(b"f");
                recipe.hash.write(&value.get().to_bits().to_le_bytes());
            }
            Value::Bool(value) => recipe.hash.write(&[b'b', u8::from(*value)]),
            Value::String(value) => {
                recipe.hash.write(b"s");
                recipe.text(value.as_bytes());
            }
            Value::None => recipe.hash.write(b"n"),
            Value::Range(range) => {
                recipe.hash.write(b"r");
                for end in [&range.start, &range.end] {
                    recipe.hash.write(&[u8::from(end.is_some())]);
                    if let Some(end) = end {
                        recipe.integer(end);
                    }
                }
                recipe.hash.write(&[u8::from(range.inclusive)]);
            }
            Value::List(list) => {
                recipe.hash.write(b"l");
                recipe.count(list.len());
                recipe
                    .inputs
                    .extend(list.items().iter().cloned().map(|input| (input, part)));
            }
            Value::Object(object) => {
                recipe.hash.write(b"o");
                recipe.count(object.fields().len());
                for name in object.shape().fields() {
                    match &name.key {
                        Key::Name(key) => {
                            recipe.hash.write(b"k");
                            recipe.text(key.as_bytes());
                        }
                        key => {
                            recipe.hash.write(b"v");
                            recipe.hash.write_hash(&self.code().key_hash(key));
                        }
                    }
                }
                recipe
                    .inputs
                    .extend(object.fields().iter().cloned().map(|input| (input, part)));
            }
            Value::Function(function) => {
                recipe.hash.write(b"c");
                self.function(&mut recipe, function);
            }
            Value::Type(ty) => {
                recipe.hash.write(b"t");
                recipe.hash.write_hash(&self.code().type_hash(ty));
            }
            Value::Extern(host) => {
                recipe.hash.write(b"x");
                self.mark(&mut recipe, host.mark());
                recipe.text(host.identity().as_bytes());
            }
            Value::Marked(_) => unreachable!("marks are encoded above"),
        }
        recipe
    }

    fn function(&self, recipe: &mut Recipe, function: &Function) {
        let (fragment, body) = function.body();
        recipe
            .hash
            .write_hash(&self.code().body_hash(fragment, body));
        recipe.count(function.outer().len());
        for capture in function.outer() {
            recipe.input(capture);
        }
        recipe.optional(function.this());
    }

    fn mark(&self, recipe: &mut Recipe, mark: &Mark) {
        let name = self.code().mark_name(&mark.id);
        recipe.text(name.as_bytes());
    }
}
