//! Fingerprints of recipes and of the contents a request has prepared.
//!
//! A value's identity is the fingerprint of how it was made: of its code's
//! identity and of its inputs' identities. Nothing is hashed until an
//! identity is asked for, by a host, a cache key or a comparison of
//! callables. Until then each value computed keeps its recipe, taken from
//! its state when its computation begins, holding the values it reads
//! (`Made::Kept`); asked, its fingerprint is found from the recipe and the
//! recipes below it, and kept in place of the recipe, which lets them go.
//!
//! A recipe holds its inputs alive, and so the values they hold. So that
//! a long loop does not hold every value it made, a value counts how many
//! recipes deep what it holds goes ([`crate::lazy::Lazy::depth`]): one more
//! than its inputs, counted when it is made and again when it is finished,
//! and the deepest of a computed value's parts. Root slots start at zero
//! because their initial captures are all uncomputed slots from the same
//! static body. A value finished more than [`DEPTH`] deep has
//! its fingerprint found at once, and counts none after: the depth of its
//! parts is forgotten, which is an approximation, but each part is bounded
//! on its own. A code's identity is found once for each
//! piece of code and kept where any thread can read it without a lock.
//!
//! An answer a host gives is hashed when its computation begins: the
//! identities of its arguments were found for the call's key, and a
//! cached answer should not keep its arguments.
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
use crate::lazy::{Kept, Lazy, Made, State, StateGuard};
use crate::operation::Need;
use crate::rest::Step;
use crate::value::{Function, List, Mark, Value};

/// The version of the encoding of values, after the tag `v`: see
/// [`Recipe::new`].
const VERSION: u8 = 2;

/// How many recipes deep a value's kept recipe can be before its
/// fingerprint is found at once, and the recipes below it let go: a bound
/// on what kept recipes keep alive, which a long loop would otherwise
/// grow without end.
pub(crate) const DEPTH: u32 = 64;

/// For each body, once a slot of it has been needed, the identity of each
/// slot's recipe: see [`ValueIdentities::recipe_code`].
type Bodies = Box<[OnceLock<Box<[OnceLock<Hash>]>>]>;

/// The program-specific part of a fingerprint is shared by its graph.
pub(crate) struct ValueIdentities {
    program: Arc<Program>,
    code: Mutex<CodeIdentities>,
    shared: crate::value::contents::Shared,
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
    fold: Option<Arc<crate::eval::Fold>>,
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
    fold: Option<Arc<crate::eval::Fold>>,
    next: std::vec::IntoIter<(Lazy, Need)>,
    cache: Option<(Lazy, Need)>,
}

impl Frame {
    fn new(recipe: Recipe, cache: Option<(Lazy, Need)>) -> Self {
        Self {
            hash: recipe.hash,
            fold: recipe.fold,
            next: recipe.inputs.into_iter(),
            cache,
        }
    }

    fn accept(&mut self, identities: &ValueIdentities, input: Hash) {
        if let Some(plan) = self.fold.take() {
            self.hash = identities.fold_steps(&plan, input);
        } else {
            self.hash.write_hash(&input);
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
            fold: None,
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

    /// A list by how it is made, which never changes: its known items and
    /// its rest, each by how it was made. It computes nothing.
    fn list(&mut self, list: &List) {
        self.hash.write(b"q");
        self.count(list.known().len());
        for item in list.known() {
            self.input(item);
        }
        self.optional(list.rest());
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
            shared: crate::value::contents::Shared::default(),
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

    /// The number of the next value made by ordered code.
    fn next_unique(&self) -> u64 {
        self.unique.fetch_add(1, Ordering::Relaxed)
    }

    /// The identity of the `made`th value of the graph made by ordered
    /// code: one no other value has, local to the graph.
    fn unique(&self, made: u64) -> Hash {
        let mut hash = Fingerprint::new();
        hash.write(&[b'v', VERSION, b'u']);
        hash.write_hash(&self.token);
        hash.write(&made.to_le_bytes());
        hash.finish()
    }

    /// Keeps how a value was made before running work takes its recipe
    /// away: the recipe itself, holding the values it reads, so that
    /// nothing is hashed until an identity is asked for. The value's lock
    /// is held, and no other is taken, but for a host's answer, which is
    /// hashed at once: see the lock order below.
    pub(crate) fn remember(&self, value: &Lazy, state: &mut StateGuard<'_>) {
        if !matches!(state.made(), Made::Unknown) {
            return;
        }
        if self.ordered(state) {
            *state.made() = Made::Unique(self.next_unique());
            return;
        }
        let kept = match &**state {
            State::Entry => Kept::Entry,
            State::Fold { plan, source } => Kept::Other(Box::new(State::Fold {
                plan: plan.clone(),
                source: source.clone(),
            })),
            State::Pending {
                fragment,
                body,
                slot,
                env,
            } => Kept::Slot {
                fragment: *fragment,
                body: *body,
                slot: *slot,
                env: env.clone(),
            },
            State::Coerce {
                source: Some(source),
                coercion,
                ..
            } => Kept::Coerce {
                source: Some(source.clone()),
                coercion: coercion.clone(),
            },
            State::Call {
                function,
                inputs,
                span,
            } => match inputs.as_slice() {
                [input] => Kept::UnaryCall {
                    function: function.clone(),
                    input: input.clone(),
                },
                _ => Kept::Other(Box::new(State::Call {
                    function: function.clone(),
                    inputs: inputs.clone(),
                    span: *span,
                })),
            },
            State::HostCall {
                callable: Some(callable),
                args,
                instance,
                span,
            } => Kept::Other(Box::new(State::HostCall {
                callable: Some(callable.clone()),
                args: args.clone(),
                instance: instance.clone(),
                span: *span,
            })),
            State::Bind {
                source: Some(source),
                object,
                span,
            } => Kept::Other(Box::new(State::Bind {
                source: Some(source.clone()),
                object: object.clone(),
                span: *span,
            })),
            // The evaluator transfers the allocation to the recipe
            // under this same lock in Made::begin_rest.
            State::Rest { .. } => return,
            // An answer a host gives is hashed now: there are few, the
            // identities of their arguments were found for the call's key,
            // and the answer, cached, should not keep its arguments.
            //
            // Hashing takes the lock of each argument, and of what each
            // was made from, one at a time, while this value's is held.
            // That cannot deadlock only because every value it reads was
            // made before it, and so locks are taken from newer values to
            // older ones, here and wherever a lock is held while another
            // is taken. A value given an input made after it, as a
            // recursive binding might be, would break that.
            State::Operation { .. } => {
                let recipe = self.origin(value, state);
                #[cfg(debug_assertions)]
                for (input, _) in &recipe.inputs {
                    debug_assert!(
                        input.born() < value.born(),
                        "a value's inputs are made before it, so locks go from newer to older"
                    );
                }
                let hash = self.walk(recipe);
                *state.made() = Made::Hash(hash);
                return;
            }
            // A value made computed is identified by its contents, found
            // when it is asked for. Nothing else reaches here: a value
            // being computed, or one that failed, kept its recipe first.
            _ => return,
        };
        *state.made() = Made::Kept(kept);
    }

    /// Finds the fingerprint of `value`, whose kept recipe is more than
    /// [`DEPTH`] recipes deep, so that it and the recipes below it let go
    /// of what they hold. Each is found once: below, they are kept as
    /// fingerprints.
    pub(crate) fn collapse(&self, value: &Lazy) {
        self.of(value, Need::Lazy)
            .expect("a computed value has an origin");
    }

    /// The recipe a kept record holds.
    fn kept_recipe(&self, value: &Lazy, kept: &Kept) -> Recipe {
        match kept {
            Kept::Entry => self.entry(),
            Kept::Slot {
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
            Kept::Coerce { source, coercion } => {
                let mut recipe = Recipe::new(b'C');
                recipe.hash.write_hash(&self.code().coercion_hash(coercion));
                recipe.input(source.as_ref().expect("a conversion keeps its source"));
                recipe
            }
            Kept::Rest(step) => self.rest(step.as_ref().expect("a kept rest has a step")),
            Kept::UnaryCall { function, input } => {
                self.call_recipe(function, std::slice::from_ref(input))
            }
            Kept::Other(state) => self.origin(value, state),
        }
    }

    pub(crate) fn of(&self, value: &Lazy, need: Need) -> Option<Hash> {
        Some(match self.source(value, need)? {
            Source::Known(hash) => hash,
            Source::Read(recipe) => self.keep(value, need, self.walk(recipe)),
        })
    }

    /// Whether we have already fingerprinted this whole container at the
    /// requested depth. A miss says nothing about its state.
    pub(crate) fn prepared(&self, value: &Value, need: Need) -> bool {
        self.shared.get(value, need).is_some()
    }

    fn keep(&self, value: &Lazy, need: Need, hash: Hash) -> Hash {
        let hash = value.keep_fingerprint(need, hash);
        if need != Need::Lazy {
            let computed = value.computed().expect("contents were read");
            self.shared.keep(computed, need, hash);
        }
        hash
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
                    Source::Known(hash) => current.accept(self, hash),
                    Source::Read(recipe) => {
                        stack.push(current);
                        current = Frame::new(recipe, Some((child, need)));
                    }
                }
            } else {
                let mut hash = current.hash.finish();
                if let Some((value, need)) = current.cache {
                    hash = self.keep(&value, need, hash);
                }
                let Some(parent) = stack.pop() else {
                    return hash;
                };
                current = parent;
                current.accept(self, hash);
            }
        }
    }

    fn source(&self, value: &Lazy, need: Need) -> Option<Source> {
        if need == Need::Lazy {
            let mut state = value.lock();
            let recipe = match state.made() {
                Made::Hash(hash) => return Some(Source::Known(*hash)),
                Made::Unique(made) => {
                    let hash = self.unique(*made);
                    *state.made() = Made::Hash(hash);
                    return Some(Source::Known(hash));
                }
                // Read here, and hashed once the lock is let go: see
                // [`ValueIdentities::walk`].
                Made::Kept(kept) => self.kept_recipe(value, kept),
                Made::Unknown => {
                    if self.ordered(&state) {
                        let hash = self.unique(self.next_unique());
                        *state.made() = Made::Hash(hash);
                        return Some(Source::Known(hash));
                    }
                    self.origin(value, &state)
                }
            };
            return Some(Source::Read(recipe));
        }
        if let Some(hash) = value.fingerprint(need) {
            return Some(Source::Known(hash));
        }
        let computed = value.computed()?;
        if let Some(hash) = self.shared.get(computed, need) {
            return Some(Source::Known(hash));
        }
        // A list's own value includes its length: until its end has been
        // reached, it is not computed as far as this need asks.
        if let Value::List(list) = computed.plain_ref()
            && list.finished().is_none()
        {
            return None;
        }
        Some(Source::Read(self.contents(computed, need)))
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

    /// Recreate exactly the identity of each pending slot, including the
    /// item only if the expression reads it. The walk has already hashed
    /// the initial value, so nested loops do not recurse or hold locks.
    fn fold_steps(&self, plan: &crate::eval::Fold, mut previous: Hash) -> Fingerprint {
        let body = self.program.fragment(plan.fragment).body(plan.body);
        let inputs = body.captures(plan.slot).len();
        // The input slots are sorted. The item comes before the accumulator.
        debug_assert!(inputs == 1 || inputs == 2);
        for item in plan.items() {
            let mut step = self.slot_prefix(plan.fragment, plan.body, plan.slot, inputs);
            if inputs == 2 {
                let value = self.contents(&Value::from(item), Need::Lazy);
                step.hash.write_hash(&value.hash.finish());
            }
            step.hash.write_hash(&previous);
            if item == plan.last() {
                return step.hash;
            }
            previous = step.hash.finish();
        }
        unreachable!("an empty loop keeps its original value")
    }

    fn origin(&self, value: &Lazy, state: &State) -> Recipe {
        match state {
            State::Entry => self.entry(),
            State::Fold { plan, source } => {
                let mut recipe = Recipe::new(b'P');
                recipe.input(source.as_ref().expect("a reduction has an initial value"));
                recipe.fold = Some(plan.clone());
                recipe
            }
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
            } => self.call_recipe(function, inputs.as_slice()),
            State::HostCall {
                callable,
                args,
                instance,
                ..
            } => {
                let mut recipe = Recipe::new(b'H');
                recipe.input(callable.as_ref().expect("a host call has its callable"));
                if let Some(instance) = instance {
                    let ty = crate::types::RtType::Callable(instance.clone());
                    recipe.hash.write_hash(&self.code().type_hash(&ty));
                }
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
            State::Rest { step, .. } => {
                self.rest(step.as_ref().expect("a pending rest has a step"))
            }
            // `Need::Lazy` encodes what `Need::Look` does, but for a list
            // with a rest, which it encodes by how it is made: see
            // [`ValueIdentities::contents`].
            State::Done => self.contents(
                value.computed().expect("a done value has contents"),
                Need::Lazy,
            ),
            State::Running { .. }
            | State::Suspended { .. }
            | State::Failed(..)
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
            Value::Bytes(bytes) => {
                recipe.hash.write(b"y");
                recipe.text(bytes);
            }
            Value::Range(_) | Value::SteppedRange(_) => {
                let (range, by) = value.range_parts().expect("a range");
                if by == &Int::ONE {
                    recipe.hash.write(b"r");
                } else {
                    recipe.hash.write(b"R");
                    recipe.integer(by);
                }
                for end in [&range.start, &range.end] {
                    recipe.hash.write(&[u8::from(end.is_some())]);
                    if let Some(end) = end {
                        recipe.integer(end);
                    }
                }
                recipe.hash.write(&[u8::from(range.inclusive)]);
            }
            // A list whose length is known, or found because the need asked
            // for its own value, is its items. A list with a rest, at
            // `Need::Lazy`, which is how a value made already computed is
            // identified, is its known items and its rest, however far the
            // rest has been computed: so its identity never depends on how
            // much of it was asked for first, and never computes it.
            Value::List(list) => match list.finished().filter(|_| need != Need::Lazy) {
                Some(items) => {
                    recipe.hash.write(b"l");
                    recipe.count(items.len());
                    recipe
                        .inputs
                        .extend(items.iter().cloned().map(|input| (input, part)));
                }
                None if list.rest().is_none() => {
                    recipe.hash.write(b"l");
                    recipe.count(list.known().len());
                    recipe
                        .inputs
                        .extend(list.known().iter().cloned().map(|input| (input, part)));
                }
                None => recipe.list(list),
            },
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
                // Held definitions are not fields. Even a complete request
                // leaves them lazy, so use their recipes at every depth,
                // including when another request already read one.
                recipe.count(object.definitions().len());
                for (key, definition) in object.definitions() {
                    recipe.hash.write(b"d");
                    recipe.text(key.as_bytes());
                    recipe.input(definition);
                }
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

    /// The recipe of a list's rest: its step, what the step reads, and the
    /// numbers it was made with.
    fn rest(&self, step: &Step) -> Recipe {
        let mut recipe = Recipe::new(b'L');
        match step {
            Step::Map { source, f } => {
                recipe.hash.write(b"m");
                recipe.input(source);
                self.function(&mut recipe, f);
            }
            Step::Filter { source, from, test } => {
                recipe.hash.write(b"f");
                recipe.list(source);
                recipe.count(*from);
                self.function(&mut recipe, test);
            }
            Step::Join { first, then } => {
                recipe.hash.write(b"j");
                recipe.input(first);
                recipe.count(then.len());
                for list in then.iter() {
                    recipe.list(list);
                }
            }
            Step::Window {
                source,
                from,
                skip,
                take,
            } => {
                recipe.hash.write(b"w");
                recipe.list(source);
                recipe.count(*from);
                recipe.count(*skip);
                recipe.hash.write(&[u8::from(take.is_some())]);
                recipe.count(take.unwrap_or(0));
            }
            Step::Chunks {
                source,
                from,
                size,
                windows,
                previous: _,
            } => {
                recipe.hash.write(b"c");
                recipe.list(source);
                recipe.count(*from);
                recipe.count(*size);
                recipe.hash.write(&[u8::from(*windows)]);
            }
            Step::Pull { iterator, pull } => {
                recipe.hash.write(b"p");
                // A range stored directly has the same recipe as the
                // already computed argument that dispatch would pass.
                recipe.input(&iterator.argument());
                self.function(&mut recipe, pull);
            }
            Step::Convert { source, coercion } => {
                recipe.hash.write(b"v");
                recipe.hash.write_hash(&self.code().coercion_hash(coercion));
                recipe.input(source);
            }
        }
        recipe
    }

    /// Pending and remembered calls have the same encoding regardless
    /// of how many arguments the retained recipe stores inline.
    fn call_recipe(&self, function: &Function, inputs: &[Option<Lazy>]) -> Recipe {
        let mut recipe = Recipe::new(b'F');
        self.function(&mut recipe, function);
        recipe.count(inputs.len());
        for input in inputs {
            recipe.optional(input.as_ref());
        }
        recipe
    }

    fn function(&self, recipe: &mut Recipe, function: &Function) {
        let (fragment, body) = function.body();
        recipe
            .hash
            .write_hash(&self.code().body_hash(fragment, body));
        if let Some(inputs) = function.inputs() {
            let plan = crate::ir::Coercion::Arguments(inputs.clone());
            recipe.hash.write_hash(&self.code().coercion_hash(&plan));
        }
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
