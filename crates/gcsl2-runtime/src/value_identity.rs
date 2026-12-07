//! Fingerprints of recipes and of the contents a request has prepared.

use std::hash::{BuildHasher, RandomState};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::identity::{CodeIdentities, Fingerprint, Hash};
use crate::int::Int;
use crate::ir::{BodyId, FragmentId, NodeKind, Program, Slot};
use crate::key::Key;
use crate::lazy::{Lazy, State};
use crate::operation::Need;
use crate::value::{Function, Mark, Value};

/// The program-specific part of a fingerprint is shared by its graph.
pub(crate) struct ValueIdentities {
    program: Arc<Program>,
    code: OnceLock<Mutex<CodeIdentities>>,
    /// What makes the identities of values made by ordered code this
    /// graph's alone: see [`ValueIdentities::unique`].
    graph: [u64; 3],
    /// How many such identities the graph has given.
    unique: AtomicU64,
}

/// How many graphs this process has made, so that each has a number.
static GRAPHS: AtomicU64 = AtomicU64::new(0);

/// Recipes without inputs can keep just their code location. Other recipes
/// keep a fingerprint so the evaluator can release their inputs.
#[derive(Clone, Copy)]
pub(crate) enum Origin {
    Entry,
    Slot(FragmentId, BodyId, Slot),
    Hash(Hash),
}

/// The data of a value followed by the fingerprints of its inputs or parts.
struct Recipe {
    hash: Fingerprint,
    inputs: Vec<(Lazy, Need)>,
}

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
        hash.write(&[b'v', 1, tag]);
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
        // Random for each process, so that no other process's graph gives
        // the same identities either.
        let random = RandomState::new();
        Self {
            program,
            code: OnceLock::new(),
            graph: [number, random.hash_one(number), random.hash_one(!number)],
            unique: AtomicU64::new(0),
        }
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

    /// An identity no other value has: of one made by ordered code.
    fn unique(&self) -> Origin {
        let mut hash = Fingerprint::new();
        hash.write(&[b'v', 1, b'u']);
        for part in self.graph {
            hash.write(&part.to_le_bytes());
        }
        let made = self.unique.fetch_add(1, Ordering::Relaxed);
        hash.write(&made.to_le_bytes());
        Origin::Hash(hash.finish())
    }

    fn code(&self) -> std::sync::MutexGuard<'_, CodeIdentities> {
        self.code
            .get_or_init(|| Mutex::new(CodeIdentities::new(self.program.clone())))
            .lock()
            .expect("code fingerprinting did not panic")
    }

    /// Keep a value's origin before running work takes the recipe away.
    pub(crate) fn remember(&self, value: &Lazy, state: &State) {
        if value.origin().is_some() {
            return;
        }
        if self.ordered(state) {
            value.keep_origin(self.unique());
            return;
        }
        let origin = match state {
            State::Entry => Origin::Entry,
            State::Pending {
                fragment,
                body,
                slot,
                env,
            } if env.is_empty() => Origin::Slot(*fragment, *body, *slot),
            State::Pending {
                fragment,
                body,
                slot,
                env,
            } => {
                let mut recipe = self.slot_prefix(*fragment, *body, *slot, env.len());
                for input in env {
                    let hash = self.of(input, Need::Lazy).expect("an input has an origin");
                    recipe.hash.write(&hash);
                }
                Origin::Hash(recipe.hash.finish())
            }
            _ => Origin::Hash(self.walk(self.origin(value, state))),
        };
        value.keep_origin(origin);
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
                    Source::Known(hash) => current.hash.write(&hash),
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
                current.hash.write(&hash);
            }
        }
    }

    fn source(&self, value: &Lazy, need: Need) -> Option<Source> {
        if let Some(hash) = value.fingerprint(need) {
            return Some(Source::Known(hash));
        }
        if need == Need::Lazy {
            if let Some(origin) = value.origin() {
                return Some(self.saved(origin));
            }
            let state = value.lock();
            // The evaluator may have saved the recipe while we waited for its lock.
            if let Some(origin) = value.origin() {
                return Some(self.saved(origin));
            }
            if self.ordered(&state) {
                return Some(self.saved(value.keep_origin(self.unique())));
            }
            Some(Source::Read(self.origin(value, &state)))
        } else {
            Some(Source::Read(self.contents(value.computed()?, need)))
        }
    }

    fn saved(&self, origin: Origin) -> Source {
        match origin {
            Origin::Entry => Source::Read(self.entry()),
            Origin::Slot(fragment, body, slot) => {
                Source::Read(self.slot(fragment, body, slot, &[]))
            }
            Origin::Hash(hash) => Source::Known(hash),
        }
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
        recipe.hash.write(&self.code().entry_hash());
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
            .write(&self.code().recipe_hash(fragment, body, slot));
        recipe.count(inputs);
        recipe
    }

    fn slot(&self, fragment: FragmentId, body: BodyId, slot: Slot, env: &[Lazy]) -> Recipe {
        let mut recipe = self.slot_prefix(fragment, body, slot, env.len());
        recipe
            .inputs
            .extend(env.iter().cloned().map(|input| (input, Need::Lazy)));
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
            } => self.slot(*fragment, *body, *slot, env),
            State::Coerce {
                source, coercion, ..
            } => {
                let mut recipe = Recipe::new(b'C');
                recipe.hash.write(&self.code().coercion_hash(coercion));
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
                    recipe.hash.write(&self.code().type_hash(ty));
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
                            recipe.hash.write(&self.code().key_hash(key));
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
                recipe.hash.write(&self.code().type_hash(ty));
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
        recipe.hash.write(&self.code().body_hash(fragment, body));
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
