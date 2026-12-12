//! Identity: what identifies code, by how it is made.
//!
//! The contract between language and host says that a definition's
//! identity does not change with comments, formatting, or unrelated code in
//! its file, is the same across processes and machines, and is computed
//! from the checked form of that one definition, so that a host can cache
//! on it. See `docs/design/effects-and-requests.md`, "Identity".
//!
//! # What is hashed
//!
//! The identity of a body of code, or of the value a slot of one holds, is
//! a hash of an encoding of its nodes, followed by their structure from
//! the body's entry and its slots' initializers, never by the numbers the
//! checker gave nodes, bodies or globals. Nothing in it is a place in the
//! source.
//!
//! - **What code reads from outside it is encoded by that thing's
//!   identity**: a global, or a slot of a body around it, by the identity
//!   of the slot's initializer, both the same way, so that a definition
//!   read through a global and one read from a slot around it agree. So a
//!   change to what code calls, or to a value it captures, changes its
//!   identity, and moving or adding unrelated declarations, which only
//!   renumbers the slots and globals around it, does not. A slot that only
//!   makes a function is encoded as that function, its name and its body's
//!   identity, and so is every function made, wherever its body was
//!   made: so a definition checked apart, which reads another through a
//!   global holding its function, and one checked in place, which makes
//!   the other's function where it refers to it, agree.
//! - **A body made inside code**, a function's, a loop's or a `try`'s, is
//!   encoded by its identity too, which encodes each of its slots, by its
//!   number, and its entry. A slot of a body is numbered by where it is
//!   written in that body, which is that body's own structure.
//! - **Code that needs itself**, a function that calls itself, or two that
//!   call each other, is found while its identity is being found. Such a
//!   reference is encoded as how far back, among the things being found,
//!   it points. So each thing's identity is found from itself, whichever
//!   was asked for first; one found on the way to another, which refers
//!   to something further back, is not kept, since it depends on where the
//!   search began.
//! - **Types are encoded by their names as written and their meanings**,
//!   a type that refers to itself once in each encoding, and the marks of
//!   distinct types and enums' members by their types' names. Never by
//!   their places in the program's table, or the numbers marks carry,
//!   which are a file's number and a place in it.
//! - **An operation is encoded by its name, as a host binds it, and its
//!   signature**, not its place in the program's table.
//!
//! # What "the same across processes" rests on
//!
//! The encoding is made from the program alone, in an order its structure
//! fixes: no address, no hash seeded for the process, and no order in which
//! a map is walked goes into it. Every variable-length part is preceded by
//! its length, every choice by a tag, and integers are written in a fixed
//! width, little-endian, so that two different encodings never read the
//! same. The first byte is the encoding's version. The hash is BLAKE3, of
//! 256 bits, which no one is known to be able to make collide: equal
//! identities decide which unordered calls are shared and whether two
//! callables are equal, so that a program or its inputs, which can choose
//! the code and strings hashed, cannot make two things one. Its first bit
//! is not the hash's but says whether the identity is local to one graph
//! (see [`is_local`]), which leaves 255 bits, and collisions at about one
//! in 2 ** 127 tries.
//!
//! # Code that a host answers
//!
//! The code identities a graph's values use (see
//! [`CodeIdentities::for_values`]) encode each operation a host answers
//! with a token of that graph, and are local to it: what such code gives
//! depends on the host, which another load can answer differently. The
//! identity of a definition (see [`CodeIdentities::new`]) is of its code
//! alone, and never local.
//!
//! # What it does not yet do
//!
//! Types and marks are encoded by the names written in their declarations,
//! which are not qualified by module: two types of one name declared in two
//! modules are encoded alike, wherever a type is encoded only by name.
//! What this needs from the checker is a name for each type declaration
//! that no other declaration of a program shares and that does not change
//! with formatting, such as its module and its name in it, as a binding
//! names it (`"module:name"`), on `TypeDef`, `Mark` and `RtImplicit`.

use std::collections::HashMap;
use std::sync::Arc;

use crate::error::{ArithError, ErrorKind, Sequence};
use crate::host::Identity;
use crate::ir::{
    ArithOp, ArmTest, BodyId, CallShape, CmpKind, CmpOp, Coercion, ContainsKind, DefinitionSource,
    Dynamic, ExitKind, FieldSource, FragmentId, GatherMode, Iterate, JoinKind, KeptRest,
    ListSource, NodeId, NodeKind, NumKind, Operation, Program, Slot, SlotRef, TypeTest,
};
use crate::key::{Key, KeyFilter};
use crate::types::{Branch, RtType, TypeDefKind};
use crate::value::{MarkId, Value};

/// The version of the encoding, its first byte: a change to the encoding
/// changes it, so that no identity of the old encoding is taken for one of
/// the new.
const VERSION: u8 = 6;

/// A fingerprint: BLAKE3, of 256 bits, whose first bit says whether it is
/// local to the graph that made it.
pub(crate) type Hash = [u8; 32];

/// Whether `hash` is local to the graph that made it: of a value made by
/// ordered code, or by code a host answers, which another load of the
/// program can make differently. Such an identity is never equal to one
/// another graph gives.
pub(crate) fn is_local(hash: &Hash) -> bool {
    hash[0] & 0x80 != 0
}

/// The fingerprint of `bytes`, local if `local`.
fn hash_bytes(bytes: &[u8], local: bool) -> Hash {
    mark(*blake3::hash(bytes).as_bytes(), local)
}

/// `hash`, with its first bit saying whether it is local.
fn mark(mut hash: Hash, local: bool) -> Hash {
    hash[0] = (hash[0] & 0x7f) | (u8::from(local) << 7);
    hash
}

/// The encoding can be much larger than its source. In particular, the
/// same conversion can occur in many fields of a shared type. Keep the
/// byte stream identical, but feed BLAKE3 in batches instead of retaining
/// the entire expanded encoding. Most frames need only a short vector.
#[derive(Default)]
struct Encoding {
    bytes: Vec<u8>,
    prefix: Option<Box<blake3::Hasher>>,
}

impl Encoding {
    const BATCH: usize = 16 * 1024;

    fn code() -> Self {
        let mut out = Self::default();
        out.push(VERSION);
        out
    }

    fn push(&mut self, byte: u8) {
        if self.bytes.len() == Self::BATCH {
            self.flush();
        }
        self.bytes.push(byte);
    }

    fn extend_from_slice(&mut self, bytes: &[u8]) {
        if bytes.len() > Self::BATCH - self.bytes.len() {
            let prefix = self.flush();
            if bytes.len() >= Self::BATCH {
                prefix.update(bytes);
                return;
            }
        }
        self.bytes.extend_from_slice(bytes);
    }

    fn flush(&mut self) -> &mut blake3::Hasher {
        let prefix = self.prefix.get_or_insert_with(Box::default);
        prefix.update(&self.bytes);
        self.bytes.clear();
        prefix
    }

    fn finish(self, local: bool) -> Hash {
        match self.prefix {
            Some(mut prefix) => mark(*prefix.update(&self.bytes).finalize().as_bytes(), local),
            None => hash_bytes(&self.bytes, local),
        }
    }
}

/// How many bytes a [`Fingerprint`] gathers before it needs a buffer on
/// the heap: enough for a recipe with a few inputs.
const INLINE: usize = 192;

/// A fingerprint being made, written to a part at a time. The bytes are
/// gathered and hashed at once: most are short, and a hasher that takes
/// them as they come is two kilobytes to move about.
pub(crate) struct Fingerprint {
    inline: [u8; INLINE],
    len: usize,
    /// Used once there are more bytes than fit inline.
    spilled: Option<Encoding>,
    local: bool,
}

impl Fingerprint {
    pub(crate) fn new() -> Self {
        Self {
            inline: [0; INLINE],
            len: 0,
            spilled: None,
            local: false,
        }
    }

    pub(crate) fn write(&mut self, bytes: &[u8]) {
        if let Some(out) = &mut self.spilled {
            out.extend_from_slice(bytes);
        } else if let Some(room) = self.inline.get_mut(self.len..self.len + bytes.len()) {
            room.copy_from_slice(bytes);
            self.len += bytes.len();
        } else {
            let out = self.spilled.insert(Encoding::default());
            out.extend_from_slice(&self.inline[..self.len]);
            out.extend_from_slice(bytes);
        }
    }

    /// Makes it local: see [`is_local`].
    pub(crate) fn make_local(&mut self) {
        self.local = true;
    }

    /// Writes the fingerprint of a part: local if the part's is.
    pub(crate) fn write_hash(&mut self, hash: &Hash) {
        self.local |= is_local(hash);
        self.write(hash);
    }

    pub(crate) fn finish(self) -> Hash {
        match self.spilled {
            Some(out) => out.finish(self.local),
            None => hash_bytes(&self.inline[..self.len], self.local),
        }
    }
}

/// A hasher for the maps of [`Item`]s, which are a few small numbers: the
/// standard one, built to resist chosen keys, costs more than the rest of
/// a lookup, and these keys are the program's own.
type Fast = std::hash::BuildHasherDefault<FastHasher>;

#[derive(Default)]
struct FastHasher(u64);

impl std::hash::Hasher for FastHasher {
    fn write(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.write_u64(u64::from(*byte));
        }
    }

    fn write_u32(&mut self, value: u32) {
        self.write_u64(u64::from(value));
    }

    fn write_u64(&mut self, value: u64) {
        self.0 = (self.0.rotate_left(5) ^ value).wrapping_mul(0x517c_c1b7_2722_0a95);
    }

    fn write_usize(&mut self, value: usize) {
        self.write_u64(value as u64);
    }

    fn finish(&self) -> u64 {
        self.0
    }
}

/// Something with an identity: a body of a fragment, all of its code, or
/// the value a slot of a body holds, which its initializer computes.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Item {
    Body(FragmentId, BodyId),
    Entry(FragmentId, NodeId),
    /// A loop's body, all of its code, whose entry is the loop's control,
    /// which the body does not record.
    Loop(FragmentId, BodyId, NodeId),
    Slot(FragmentId, BodyId, Slot),
    /// A runtime recipe supplies the initializer's captures as inputs.
    Recipe(FragmentId, BodyId, Slot),
}

impl Item {
    fn body(self) -> (FragmentId, BodyId) {
        match self {
            Item::Body(fragment, body)
            | Item::Loop(fragment, body, _)
            | Item::Recipe(fragment, body, _)
            | Item::Slot(fragment, body, _) => (fragment, body),
            Item::Entry(fragment, _) => (fragment, BodyId::ROOT),
        }
    }

    /// Whether all of its body's code is encoded with it, so that a slot
    /// of the body is encoded by its number.
    fn is_body(self) -> bool {
        matches!(self, Item::Body(..) | Item::Loop(..))
    }
}

/// The identities of a program's code, each found when it is first asked
/// for, and kept. Finding none costs nothing.
pub struct CodeIdentities {
    program: Arc<Program>,
    /// For each fragment, once it is needed, the body each of its bodies is
    /// made in, if it is made in one.
    parents: Vec<Option<Box<[Option<BodyId>]>>>,
    /// The name of the type each mark is of, once it is needed.
    marks: Option<HashMap<MarkId, Arc<str>>>,
    /// The name of each enum, by the number its members' marks carry.
    families: HashMap<u64, Arc<str>>,
    /// The identities found that do not depend on where a search began.
    found: HashMap<Item, Hash, Fast>,
    /// For the code of a graph's values, the graph's token: see
    /// [`CodeIdentities::for_values`].
    token: Option<Hash>,
}

/// What is left to encode of a thing whose identity is being found, last
/// first.
enum Work {
    /// A node of the body the thing is in.
    Node(NodeId),
    /// A slot, as the body's code refers to it.
    Slot(SlotRef),
    /// Another thing, by its identity.
    Item(Item),
}

/// A thing whose identity is being found.
struct Frame {
    item: Item,
    out: Encoding,
    work: Vec<Work>,
    /// The lowest place, among the things being found, that its encoding
    /// referred to as how far back it is, if any.
    lowest: usize,
    /// The type declarations whose meanings its encoding holds, so that a
    /// type that refers to itself is encoded once.
    types: Vec<u32>,
    /// Whether it is local to a graph: see [`is_local`].
    local: bool,
    /// The conversions of the program's table its encoding holds, so that
    /// a conversion that refers to itself is encoded once.
    coercions: Vec<u32>,
}

impl CodeIdentities {
    /// The identities of `program`'s code, none found yet.
    pub fn new(program: Arc<Program>) -> Self {
        let parents = vec![None; program.fragment_count()];
        Self {
            program,
            parents,
            marks: None,
            families: HashMap::new(),
            found: HashMap::default(),
            token: None,
        }
    }

    /// The identities of `program`'s code as a graph's values use them:
    /// each operation a host answers is encoded with `token`, the graph's,
    /// so that code that calls one, however deep, has an identity local to
    /// the graph.
    pub(crate) fn for_values(program: Arc<Program>, token: Hash) -> Self {
        Self {
            token: Some(token),
            ..Self::new(program)
        }
    }

    /// The identity of body `body` of `fragment`, all of its code: that of
    /// a definition, if it is a function's body.
    pub fn body(&mut self, fragment: FragmentId, body: BodyId) -> Identity {
        Identity::of_hash(&self.body_hash(fragment, body))
    }

    pub(crate) fn body_hash(&mut self, fragment: FragmentId, body: BodyId) -> Hash {
        self.find(Item::Body(fragment, body))
    }

    pub(crate) fn entry_hash(&mut self) -> Hash {
        self.find(Item::Entry(self.program.entry(), self.program.root()))
    }

    pub(crate) fn recipe_hash(&mut self, fragment: FragmentId, body: BodyId, slot: Slot) -> Hash {
        self.find(Item::Recipe(fragment, body, slot))
    }

    pub(crate) fn coercion_hash(&mut self, coercion: &Coercion) -> Hash {
        self.encode(|code, frame| code.coercion(frame, coercion))
    }

    pub(crate) fn type_hash(&mut self, ty: &RtType) -> Hash {
        self.encode(|code, frame| code.rt_type(frame, ty))
    }

    pub(crate) fn key_hash(&mut self, key: &Key) -> Hash {
        self.encode(|code, frame| code.key(frame, key))
    }

    fn encode(&mut self, encode: impl FnOnce(&mut Self, &mut Frame)) -> Hash {
        let mut frame = Frame {
            item: Item::Entry(self.program.entry(), self.program.root()),
            out: Encoding::code(),
            work: Vec::new(),
            lowest: usize::MAX,
            types: Vec::new(),
            coercions: Vec::new(),
            local: false,
        };
        encode(self, &mut frame);
        frame.out.finish(frame.local)
    }

    /// Each function of the program, with its name and its identity: the
    /// body of each definition, or lambda, that code makes a function of.
    /// A reference to a definition makes the function anew where it is
    /// written, so a function is found from the code that refers to it, and
    /// listed once, the first time, by fragment, from each fragment's root
    /// body down.
    pub fn definitions(&mut self) -> Vec<(Arc<str>, Identity)> {
        let program = self.program.clone();
        let mut found = Vec::new();
        for index in 0..program.fragment_count() {
            let fragment = FragmentId::new(index);
            let code = program.fragment(fragment);
            let mut seen = std::collections::HashSet::from([BodyId::ROOT]);
            // Each body to look in, with a node its body does not record as
            // its entry: the program's value, a node of its entry's root
            // body, or a loop's control.
            let root = (fragment == program.entry()).then(|| program.root());
            let mut bodies = vec![(BodyId::ROOT, root)];
            let mut next = 0;
            while let Some(&(body, more)) = bodies.get(next) {
                next += 1;
                let of = code.body(body);
                let mut work: Vec<NodeId> = (of.input_count()..of.slot_count())
                    .filter_map(|slot| of.initializer(Slot::new(slot)))
                    .chain(of.entry_node())
                    .chain(more)
                    .collect();
                work.reverse();
                while let Some(id) = work.pop() {
                    let kind = &code.node(id).kind;
                    let made: Vec<(BodyId, Option<NodeId>)> = match kind {
                        NodeKind::Closure {
                            body: function,
                            name,
                            ..
                        } => {
                            if !seen.contains(function) {
                                found.push((name.clone(), fragment, *function));
                            }
                            vec![(*function, None)]
                        }
                        NodeKind::Loop(looping) => vec![(looping.body, Some(looping.control))],
                        NodeKind::Try(trying) => std::iter::once(trying.body)
                            .chain(trying.catch)
                            .map(|body| (body, None))
                            .collect(),
                        NodeKind::Specialize { body: instance, .. }
                            if program.specialization_fragment(fragment, id) == fragment =>
                        {
                            vec![(*instance, None)]
                        }
                        _ => Vec::new(),
                    };
                    for (made, more) in made {
                        if seen.insert(made) {
                            bodies.push((made, more));
                        }
                    }
                    work.extend(kind.operands().rev());
                }
            }
        }
        found
            .into_iter()
            .map(|(name, fragment, body)| (name, self.body(fragment, body)))
            .collect()
    }

    /// The identity of the value that slot `slot` of a run of body `body` of
    /// `fragment` holds, as its initializer computes it. `None` for an
    /// input, which whatever runs the body gives.
    pub fn slot(&mut self, fragment: FragmentId, body: BodyId, slot: Slot) -> Option<Identity> {
        self.program.body((fragment, body)).initializer(slot)?;
        Some(Identity::of_hash(
            &self.find(Item::Slot(fragment, body, slot)),
        ))
    }

    /// Finds the identity of `item`, and of each thing it refers to that
    /// has none found yet, on an explicit stack, so that code nested however
    /// deeply, or a chain of values however long, is found without
    /// recursing.
    fn find(&mut self, item: Item) -> Hash {
        if let Some(found) = self.found.get(&item) {
            return *found;
        }
        let mut stack = vec![self.frame(item)];
        // Most recipes do not descend into another item. Use an index
        // for deep searches so checking back edges stays linear.
        let mut active: Option<HashMap<Item, usize, Fast>> = None;
        // The identity of a thing just found, which the frame below refers
        // to, if it was not kept.
        let mut done: Option<(Item, Hash)> = None;
        loop {
            let top = stack.len() - 1;
            let Some(work) = stack[top].work.pop() else {
                let frame = stack.pop().expect("the top is there");
                if let Some(active) = &mut active {
                    active.remove(&frame.item);
                }
                let hash = frame.out.finish(frame.local);
                // It refers to nothing found before it, so it is the same
                // wherever a search for it begins.
                if frame.lowest >= top {
                    self.found.insert(frame.item, hash);
                }
                let Some(below) = stack.last_mut() else {
                    return hash;
                };
                below.lowest = below.lowest.min(frame.lowest);
                done = Some((frame.item, hash));
                continue;
            };
            match work {
                Work::Node(id) => self.node(&mut stack[top], id),
                Work::Slot(slot) => self.slot_ref(&mut stack[top], slot),
                Work::Item(item) => {
                    if let Some(hash) = self.found.get(&item).copied().or_else(|| {
                        done.take()
                            .filter(|(just, _)| *just == item)
                            .map(|(_, hash)| hash)
                    }) {
                        let frame = &mut stack[top];
                        frame.local |= is_local(&hash);
                        frame.out.push(b'r');
                        frame.out.extend_from_slice(&hash);
                    } else if let Some(at) = match &active {
                        Some(active) => active.get(&item).copied(),
                        None => stack.iter().position(|frame| frame.item == item),
                    } {
                        let frame = &mut stack[top];
                        frame.out.push(b'b');
                        number(&mut frame.out, top - at);
                        frame.lowest = frame.lowest.min(at);
                    } else {
                        stack[top].work.push(Work::Item(item));
                        let frame = self.frame(item);
                        if active.is_none() && stack.len() == 32 {
                            active = Some(
                                stack
                                    .iter()
                                    .enumerate()
                                    .map(|(at, frame)| (frame.item, at))
                                    .collect(),
                            );
                        }
                        if let Some(active) = &mut active {
                            active.insert(item, stack.len());
                        }
                        stack.push(frame);
                    }
                }
            }
        }
    }

    /// A frame that finds `item`'s identity: what it begins with, and what
    /// is left to encode.
    fn frame(&mut self, item: Item) -> Frame {
        let program = self.program.clone();
        let mut out = Encoding::code();
        let mut work = Vec::new();
        match item {
            Item::Body(fragment, body) | Item::Loop(fragment, body, _) => {
                let code = program.fragment(fragment).body(body);
                let entry = match item {
                    Item::Loop(.., control) => Some(control),
                    _ => code.entry_node(),
                };
                out.push(b'B');
                number(&mut out, code.input_count());
                flag(&mut out, code.is_method());
                flag(&mut out, code.is_stateful());
                match code.shape() {
                    Some(shape) => {
                        out.push(b's');
                        call_shape(&mut out, shape);
                    }
                    None => out.push(b'n'),
                }
                // A method's synthetic receiver default belongs to the
                // environment in which it was made. Checking a definition
                // apart builds it without that environment. Its explicitly
                // declared defaults are part of its code in either case.
                let receiver = code.is_method().then(|| code.default_for(0)).flatten();
                for input in usize::from(code.is_method())..code.input_count() {
                    match code.default_for(input) {
                        Some(slot) => {
                            out.push(b'd');
                            number(&mut out, slot.index());
                        }
                        None => out.push(b'n'),
                    }
                }
                number(
                    &mut out,
                    code.slot_count() - code.input_count() - usize::from(receiver.is_some()),
                );
                number(&mut out, usize::from(entry.is_some()));
                // Each slot's initializer, in order, then the entry: pushed
                // in reverse.
                work.extend(entry.map(Work::Node));
                for slot in (code.input_count()..code.slot_count()).rev() {
                    let slot = Slot::new(slot);
                    if Some(slot) == receiver {
                        continue;
                    }
                    let initializer = code
                        .initializer(slot)
                        .expect("a slot past the inputs has an initializer");
                    work.push(Work::Node(initializer));
                }
            }
            Item::Slot(fragment, body, slot) | Item::Recipe(fragment, body, slot) => {
                out.push(if matches!(item, Item::Slot(..)) {
                    b'S'
                } else {
                    b'R'
                });
                let initializer = program
                    .fragment(fragment)
                    .body(body)
                    .initializer(slot)
                    .expect("only a slot with an initializer has an identity");
                work.push(Work::Node(initializer));
            }
            Item::Entry(_, root) => {
                out.push(b'E');
                work.push(Work::Node(root));
            }
        }
        let mut frame = Frame {
            item,
            out,
            work,
            lowest: usize::MAX,
            types: Vec::new(),
            coercions: Vec::new(),
            local: false,
        };
        // A test against Type<T> can distinguish otherwise identical
        // bodies by the callable signatures they retain.
        if let Item::Body(fragment, body) = item {
            let code = program.fragment(fragment).body(body);
            flag(&mut frame.out, code.needs_instance());
            number(&mut frame.out, code.host_params().len());
            for param in code.host_params() {
                self.rt_type(&mut frame, param);
            }
            flag(&mut frame.out, code.host_result().is_some());
            if let Some(result) = code.host_result() {
                self.rt_type(&mut frame, result);
            }
        }
        frame
    }

    /// The body `up` bodies out from `body` of `fragment`, if it is known.
    fn ancestor(&mut self, fragment: FragmentId, mut body: BodyId, up: u32) -> Option<BodyId> {
        let program = self.program.clone();
        let parents = self.parents[fragment.index()]
            .get_or_insert_with(|| parents(&program, fragment).into_boxed_slice());
        for _ in 0..up {
            body = parents[body.index()]?;
        }
        Some(body)
    }

    /// Encodes `slot`, as code in the body of `frame` refers to it.
    fn slot_ref(&mut self, frame: &mut Frame, slot: SlotRef) {
        let (fragment, body) = frame.item.body();
        if let Item::Recipe(_, _, initializer) = frame.item {
            let captures = self.program.body((fragment, body)).captures(initializer);
            let input = captures
                .binary_search(&slot)
                .expect("an initializer reads only its captures");
            frame.out.extend_from_slice(&[11, b'c']);
            number(&mut frame.out, input);
            return;
        }
        // A slot of the body whose code is all encoded here: by its number.
        if slot.up == 0 && frame.item.is_body() {
            frame.out.extend_from_slice(&[11, b'l']);
            number(&mut frame.out, slot.slot.index());
            return;
        }
        let Some(owner) = self.ancestor(fragment, body, slot.up) else {
            // Not made in a body that is known: as it is written.
            frame.out.extend_from_slice(&[11, b'u']);
            number(&mut frame.out, slot.up as usize);
            number(&mut frame.out, slot.slot.index());
            return;
        };
        let code = self.program.fragment(fragment).body(owner);
        if code.initializer(slot.slot).is_none() {
            // An input, which whatever runs the body gives: by how far out
            // it is, and its number.
            frame.out.extend_from_slice(&[11, b'p']);
            number(&mut frame.out, slot.up as usize);
            number(&mut frame.out, slot.slot.index());
            return;
        }
        self.read(frame, fragment, owner, slot.slot);
    }

    /// Encodes a read of `slot` of `body` of `fragment`, a slot around the
    /// code of `frame` or a global, by the identity of its initializer. A
    /// slot that only makes a function, as a definition checked apart is
    /// read through, is encoded as the function made where it is read,
    /// which is how a definition checked in place refers to another: so
    /// the two agree.
    fn read(&mut self, frame: &mut Frame, fragment: FragmentId, body: BodyId, slot: Slot) {
        let program = self.program.clone();
        let code = program.fragment(fragment);
        let initializer = code
            .body(body)
            .initializer(slot)
            .expect("an input is not read by its identity");
        if let NodeKind::Closure {
            body: function,
            up: 0,
            name,
            this: None,
        } = &code.node(initializer).kind
        {
            closure(&mut frame.out, name, false);
            frame.work.push(Work::Item(Item::Body(fragment, *function)));
            return;
        }
        frame.out.push(11);
        frame
            .work
            .push(Work::Item(Item::Slot(fragment, body, slot)));
    }

    /// The declaration behind a closure which is statically unbound.
    /// A linked method is bound by a separate node at its use.
    fn unbound_method(
        &self,
        mut fragment: FragmentId,
        mut node: NodeId,
    ) -> Option<(FragmentId, BodyId, Arc<str>)> {
        let mut seen = std::collections::HashSet::new();
        while seen.insert((fragment, node)) {
            match &self.program.fragment(fragment).node(node).kind {
                NodeKind::Global(global) => {
                    let global = self.program.global(self.program.linked(fragment, *global));
                    fragment = global.fragment;
                    node = self
                        .program
                        .body((fragment, BodyId::ROOT))
                        .initializer(global.slot)?;
                }
                NodeKind::Closure {
                    body,
                    name,
                    this: None,
                    ..
                } if self.program.body((fragment, *body)).is_method() => {
                    return Some((fragment, *body, name.clone()));
                }
                _ => return None,
            }
        }
        None
    }

    /// The names of the types marks are of, and of the enums, by the
    /// numbers they carry: made the first time one is needed.
    fn names(&mut self) -> &HashMap<MarkId, Arc<str>> {
        if self.marks.is_none() {
            let mut marks = HashMap::new();
            for def in self.program.type_defs() {
                match &def.kind {
                    TypeDefKind::Distinct(mark)
                    | TypeDefKind::Member { mark, .. }
                    | TypeDefKind::Extern(mark) => {
                        marks.insert(mark.clone(), def.name.clone());
                    }
                    TypeDefKind::Enum(family) => {
                        self.families.insert(*family, def.name.clone());
                    }
                    TypeDefKind::Alias => {}
                }
            }
            self.marks = Some(marks);
        }
        self.marks.as_ref().expect("made above")
    }

    /// The name of the type that values carrying `mark` are of.
    pub(crate) fn mark_name(&mut self, mark: &MarkId) -> Arc<str> {
        if let Some(name) = self.names().get(mark) {
            return name.clone();
        }
        match mark {
            // A member created by constructing it, with no declaration: by
            // its enum's name and its own.
            MarkId::Member { family, name } => {
                self.names();
                let family = self
                    .families
                    .get(family)
                    .cloned()
                    .unwrap_or_else(|| format!("?{family}").into());
                format!("{family}::{name}").into()
            }
            MarkId::Distinct(number) => format!("?{number}").into(),
        }
    }

    /// The name of the enum declared with the number `family`.
    fn family_name(&mut self, family: u64) -> Arc<str> {
        self.names();
        self.families
            .get(&family)
            .cloned()
            .unwrap_or_else(|| "?".into())
    }

    /// Encodes node `id` of the body of `frame`, and arranges for what it
    /// computes from to be encoded after it, in order.
    fn node(&mut self, frame: &mut Frame, id: NodeId) {
        let program = self.program.clone();
        let (fragment, _) = frame.item.body();
        let kind = &program.fragment(fragment).node(id).kind;
        // What is encoded after the node's own parts, in order.
        let mut next: Vec<Work> = Vec::new();
        let nodes = |next: &mut Vec<Work>, ids: &[NodeId]| {
            next.extend(ids.iter().copied().map(Work::Node));
        };
        let out = &mut frame.out;
        match kind {
            NodeKind::Const(value) => {
                out.push(1);
                self.value(frame, value);
            }
            NodeKind::Neg(kind, operand) => {
                out.push(2);
                num_kind(out, *kind);
                next.push(Work::Node(*operand));
            }
            NodeKind::IntToFloat(operand) => {
                out.push(3);
                next.push(Work::Node(*operand));
            }
            NodeKind::SpreadItems(operand) => {
                out.push(4);
                next.push(Work::Node(*operand));
            }
            NodeKind::Arith(op, kind, left, right) => {
                out.push(5);
                out.push(arith_op(*op));
                num_kind(out, *kind);
                nodes(&mut next, &[*left, *right]);
            }
            NodeKind::Compare(op, kind, left, right) => {
                out.push(6);
                out.push(cmp_op(*op));
                out.push(cmp_kind(*kind));
                nodes(&mut next, &[*left, *right]);
            }
            NodeKind::Chain(operands, comparisons) => {
                out.push(7);
                number(out, comparisons.len());
                for (op, kind) in comparisons {
                    out.push(cmp_op(*op));
                    out.push(cmp_kind(*kind));
                }
                number(out, operands.len());
                nodes(&mut next, operands);
            }
            NodeKind::Not(operand) => {
                out.push(8);
                next.push(Work::Node(*operand));
            }
            NodeKind::And(left, right) => {
                out.push(9);
                nodes(&mut next, &[*left, *right]);
            }
            NodeKind::Or(left, right) => {
                out.push(10);
                nodes(&mut next, &[*left, *right]);
            }
            // A slot's encoding says how it is read: see `slot_ref`.
            NodeKind::Load(slot) => next.push(Work::Slot(*slot)),
            // As a slot around the code is: by the identity of its
            // initializer.
            NodeKind::Global(global) => {
                let global = program.global(program.linked(fragment, *global));
                self.read(frame, global.fragment, BodyId::ROOT, global.slot);
            }
            NodeKind::Bind(function, this) => {
                if let Some((fragment, body, name)) = self.unbound_method(fragment, *function) {
                    closure(out, &name, true);
                    next.push(Work::Item(Item::Body(fragment, body)));
                } else {
                    out.push(13);
                    next.push(Work::Node(*function));
                }
                next.push(Work::Slot(*this));
            }
            // A tag of its own, which no encoding before it has: a function
            // kept to its own fields behaves differently from the same one
            // that a read can bind.
            NodeKind::KeepOwn(function) => {
                out.push(57);
                next.push(Work::Node(*function));
            }
            NodeKind::Object(object) => {
                out.push(14);
                let fields = object.shape.fields();
                number(out, fields.len());
                for field in fields {
                    self.key(frame, &field.key);
                    text(&mut frame.out, &field.written);
                }
                let out = &mut frame.out;
                number(out, object.spreads.len());
                nodes(&mut next, &object.spreads);
                for source in &object.fields {
                    match source {
                        FieldSource::Slot(slot) => {
                            out.push(b's');
                            next.push(Work::Slot(*slot));
                        }
                        FieldSource::Spread { spread, field } => {
                            out.push(b'p');
                            number(out, *spread as usize);
                            number(out, *field as usize);
                        }
                    }
                }
                number(out, object.keys.len());
                nodes(&mut next, &object.keys);
                number(out, object.dynamic.len());
                for dynamic in &object.dynamic {
                    match dynamic {
                        Dynamic::Spread { spread, before } => {
                            out.push(b'p');
                            number(out, *spread as usize);
                            number(out, *before as usize);
                        }
                        Dynamic::Entry { key, value, before } => {
                            out.push(b'e');
                            number(out, *key as usize);
                            number(out, *before as usize);
                            next.push(Work::Slot(*value));
                        }
                    }
                }
                // Its definitions of other kinds, which are not fields but
                // are what it holds.
                number(out, object.definitions().len());
                for (key, source) in object.definitions() {
                    text(out, key);
                    match source {
                        DefinitionSource::Slot(slot) => {
                            out.push(b's');
                            next.push(Work::Slot(*slot));
                        }
                        DefinitionSource::Spread(spread) => {
                            out.push(b'p');
                            number(out, *spread as usize);
                        }
                    }
                }
            }
            NodeKind::Field(object, index) => {
                out.push(15);
                number(out, *index as usize);
                next.push(Work::Node(*object));
            }
            NodeKind::Interpolate { texts, values } => {
                out.push(16);
                number(out, texts.len());
                for part in texts {
                    text(out, part);
                }
                nodes(&mut next, values);
            }
            NodeKind::Join(kind, left, right) => {
                out.push(17);
                out.push(match kind {
                    JoinKind::String => 0,
                    JoinKind::List => 1,
                });
                nodes(&mut next, &[*left, *right]);
            }
            NodeKind::Loop(looping) => {
                out.push(18);
                out.push(match looping.iterate {
                    Iterate::Nothing => 0,
                    Iterate::List { positions: false } => 1,
                    Iterate::List { positions: true } => 2,
                    Iterate::Range => 3,
                    Iterate::String => 4,
                    Iterate::Object { bind: false } => 5,
                    Iterate::Object { bind: true } => 9,
                    Iterate::Pull { positions: false } => 6,
                    Iterate::Pull { positions: true } => 7,
                    Iterate::Stream => 8,
                });
                number(out, looping.exits.len());
                for exit in &looping.exits {
                    out.push(match exit.kind {
                        ExitKind::Next => 0,
                        ExitKind::Skip => 1,
                        ExitKind::Stop => 2,
                        ExitKind::Return => 3,
                    });
                    number(out, exit.carried.len());
                    for slot in &exit.carried {
                        number(out, slot.index());
                    }
                    match exit.value {
                        Some(slot) => {
                            out.push(b'v');
                            number(out, slot.index());
                        }
                        None => out.push(b'n'),
                    }
                }
                flag(out, looping.collect);
                flag(out, looping.returns);
                match &looping.keys {
                    Some(keys) => {
                        out.push(b'k');
                        self.key_filter(frame, keys);
                    }
                    None => frame.out.push(b'n'),
                }
                let out = &mut frame.out;
                flag(out, looping.iterable.is_some());
                next.extend(looping.iterable.map(Work::Node));
                flag(out, looping.pull.is_some());
                next.extend(looping.pull.map(Work::Node));
                next.push(Work::Item(Item::Loop(
                    fragment,
                    looping.body,
                    looping.control,
                )));
                number(out, looping.initial.len());
                next.extend(looping.initial.iter().copied().map(Work::Slot));
            }
            NodeKind::List(list) => {
                out.push(19);
                number(out, list.spreads.len());
                nodes(&mut next, &list.spreads);
                number(out, list.items.len());
                for item in &list.items {
                    match item {
                        ListSource::Slot(slot) => {
                            out.push(b's');
                            next.push(Work::Slot(*slot));
                        }
                        ListSource::Spread(spread) => {
                            out.push(b'p');
                            number(out, *spread as usize);
                        }
                    }
                }
            }
            NodeKind::Range {
                start,
                end,
                inclusive,
            } => {
                out.push(20);
                flag(out, start.is_some());
                flag(out, end.is_some());
                flag(out, *inclusive);
                next.extend(start.iter().chain(end).copied().map(Work::Node));
            }
            NodeKind::Index(sequence, base, index) => {
                out.push(21);
                out.push(sequence_tag(*sequence));
                nodes(&mut next, &[*base, *index]);
            }
            NodeKind::Slice(sequence, base, range) => {
                out.push(22);
                out.push(sequence_tag(*sequence));
                nodes(&mut next, &[*base, *range]);
            }
            NodeKind::CheckLength { list, count, rest } => {
                out.push(23);
                number(out, *count);
                flag(out, *rest);
                next.push(Work::Node(*list));
            }
            NodeKind::Contains {
                kind,
                negate,
                needle,
                haystack,
                by,
                keys,
            } => {
                out.push(24);
                out.push(match kind {
                    ContainsKind::Item => 0,
                    ContainsKind::Substring => 1,
                    ContainsKind::Key => 2,
                });
                flag(out, *negate);
                nodes(&mut next, &[*needle, *haystack]);
                flag(&mut frame.out, by.is_some());
                if let Some(by) = by {
                    self.type_tests(frame, &by.tests);
                    next.push(Work::Node(by.project));
                }
                // Only a key looked for has them, so nothing else's
                // identity changes.
                if *kind == ContainsKind::Key {
                    flag(&mut frame.out, keys.is_some());
                    if let Some(keys) = keys {
                        self.key_filter(frame, keys);
                    }
                }
            }
            NodeKind::EqualBy {
                negate,
                left,
                right,
                by,
            } => {
                out.push(50);
                flag(out, *negate);
                self.type_tests(frame, &by.tests);
                nodes(&mut next, &[*left, *right, by.project]);
            }
            NodeKind::ShowBy { value, by } => {
                out.push(51);
                self.type_tests(frame, &by.tests);
                nodes(&mut next, &[*value, by.project]);
            }
            NodeKind::KeyBy { value, by } => {
                out.push(53);
                self.type_tests(frame, &by.tests);
                nodes(&mut next, &[*value, by.project]);
            }
            NodeKind::Gather { pairs, mode, by } => {
                out.push(54);
                out.push(match mode {
                    GatherMode::Distinct => 0,
                    GatherMode::Replace => 1,
                    GatherMode::Group => 2,
                });
                flag(out, by.is_some());
                match by {
                    Some(by) => {
                        self.type_tests(frame, &by.tests);
                        nodes(&mut next, &[*pairs, by.project]);
                    }
                    None => next.push(Work::Node(*pairs)),
                }
            }
            NodeKind::View { object, filter } => {
                out.push(55);
                self.key_filter(frame, filter);
                next.push(Work::Node(*object));
            }
            NodeKind::If {
                condition,
                branches,
            } => {
                out.push(25);
                nodes(&mut next, &[*condition, branches[0], branches[1]]);
            }
            NodeKind::Is(tests, operand) => {
                out.push(26);
                self.type_tests(frame, tests);
                next.push(Work::Node(*operand));
            }
            NodeKind::OutermostIs(tests, operand) => {
                out.push(52);
                self.type_tests(frame, tests);
                next.push(Work::Node(*operand));
            }
            NodeKind::Match {
                scrutinee,
                tests,
                arms,
                guards,
            } => {
                out.push(27);
                number(out, tests.len());
                for test in tests {
                    match test {
                        ArmTest::Any => frame.out.push(b'a'),
                        ArmTest::Kind(kinds) => {
                            frame.out.push(b'k');
                            self.type_tests(frame, kinds);
                        }
                        ArmTest::Guard(guard) => {
                            frame.out.push(b'g');
                            number(&mut frame.out, *guard as usize);
                        }
                    }
                }
                let out = &mut frame.out;
                number(out, arms.len());
                number(out, guards.len());
                next.push(Work::Node(*scrutinee));
                nodes(&mut next, arms);
                nodes(&mut next, guards);
            }
            // `hint` is where the field usually is, which changes nothing
            // the field read gives.
            NodeKind::FieldNamed {
                object, name, bind, ..
            } => {
                out.push(28);
                flag(out, *bind);
                self.key(frame, name);
                next.push(Work::Node(*object));
            }
            NodeKind::Definition { object, key } => {
                out.push(56);
                text(out, key);
                next.push(Work::Node(*object));
            }
            NodeKind::Lookup {
                object,
                key,
                filter,
                optional,
            } => {
                out.push(29);
                flag(out, *optional);
                self.key_filter(frame, filter);
                nodes(&mut next, &[*object, *key]);
            }
            NodeKind::Coerce(operand, coercion) => {
                out.push(30);
                self.coercion(frame, coercion);
                next.push(Work::Node(*operand));
            }
            NodeKind::Mark(operand, mark) => {
                out.push(31);
                let name = self.mark_name(&mark.id);
                text(&mut frame.out, &name);
                text(&mut frame.out, &mark.shown);
                next.push(Work::Node(*operand));
            }
            NodeKind::TestType {
                value,
                ty,
                check_signatures,
            } => {
                out.push(32);
                flag(out, *check_signatures);
                nodes(&mut next, &[*value, *ty]);
            }
            NodeKind::TypeUnion(left, right) => {
                out.push(33);
                nodes(&mut next, &[*left, *right]);
            }
            NodeKind::Specialize {
                function,
                body: instance,
            } => {
                out.push(34);
                next.push(Work::Node(*function));
                let home = program.specialization_fragment(fragment, id);
                next.push(Work::Item(Item::Body(home, *instance)));
            }
            // Not by how many bodies out its body was made, which only says
            // where the values it reads come from: its body's identity
            // encodes those by their identities.
            NodeKind::Closure {
                body: function,
                name,
                this,
                ..
            } => {
                closure(out, name, this.is_some());
                next.push(Work::Item(Item::Body(fragment, *function)));
                next.extend(this.map(Work::Slot));
            }
            NodeKind::CallInPlace {
                callee,
                args,
                state,
            } => {
                out.push(36);
                next.push(Work::Node(*callee));
                arguments(out, &mut next, args);
                next.push(Work::Slot(*state));
            }
            NodeKind::Call { callee, args } => {
                out.push(37);
                next.push(Work::Node(*callee));
                arguments(out, &mut next, args);
            }
            NodeKind::HasLength { list, len } => {
                out.push(38);
                number(out, *len);
                next.push(Work::Node(*list));
            }
            NodeKind::Unreachable => out.push(39),
            NodeKind::Builtin(builtin, operand) => {
                out.push(49);
                text(out, builtin.name());
                next.push(Work::Node(*operand));
            }
            NodeKind::BuiltinMany(builtin, operands) => {
                out.push(49);
                text(out, builtin.name());
                if *builtin == crate::Builtin::DataDecode {
                    // Its target can be a dynamic type value. Any of the
                    // linked constructors can affect the result, even if
                    // the reader's own source has not changed.
                    number(out, program.data_constructors.len());
                    for (id, constructor) in &program.data_constructors {
                        text(&mut frame.out, &program.type_def(*id).name);
                        match constructor {
                            crate::types::DataConstructor::Unavailable => {
                                flag(&mut frame.out, false)
                            }
                            crate::types::DataConstructor::Checked { function, input } => {
                                flag(&mut frame.out, true);
                                self.rt_type(frame, input);
                                let global = program.global(*function);
                                self.read(frame, global.fragment, BodyId::ROOT, global.slot);
                            }
                        }
                    }
                }
                next.extend(operands.iter().copied().map(Work::Node));
            }
            NodeKind::Fail(kind) => {
                out.push(41);
                self.error_kind(frame, kind);
            }
            NodeKind::Try(trying) => {
                out.push(42);
                flag(out, trying.catch.is_some());
                next.push(Work::Item(Item::Body(fragment, trying.body)));
                next.extend(
                    trying
                        .catch
                        .map(|catch| Work::Item(Item::Body(fragment, catch))),
                );
            }
            NodeKind::Report(report) => {
                out.push(43);
                text(out, &report.condition);
                number(out, report.texts.len());
                for part in &report.texts {
                    text(out, part);
                }
                flag(out, report.compares);
                flag(out, report.message.is_some());
                number(out, report.shown.len());
                nodes(&mut next, &report.shown);
                next.extend(report.message.map(Work::Node));
            }
            NodeKind::Guarded(guarded) => {
                out.push(44);
                number(out, guarded.len());
                nodes(&mut next, guarded);
            }
            NodeKind::Throw(error, cause) => {
                out.push(45);
                flag(out, cause.is_some());
                next.push(Work::Node(*error));
                next.extend(cause.map(Work::Node));
            }
            NodeKind::Diverge(operands) => {
                out.push(46);
                number(out, operands.len());
                nodes(&mut next, operands);
            }
            NodeKind::Operation { op, inputs } => {
                out.push(47);
                self.operation(frame, program.operation(*op));
                if let Some(token) = self.token.filter(|_| program.operation_needs_host(*op)) {
                    frame.out.extend_from_slice(&token);
                    frame.local = true;
                }
                number(&mut frame.out, inputs.len());
                next.extend(inputs.iter().copied().map(Work::Slot));
            }
            NodeKind::Abort(reason) => {
                out.push(48);
                next.push(Work::Node(*reason));
            }
            NodeKind::Parallel { names, branches } => {
                out.push(58);
                number(out, names.len());
                for name in names {
                    flag(out, name.is_some());
                    if let Some(name) = name {
                        text(out, name);
                    }
                }
                nodes(&mut next, branches);
            }
            NodeKind::Defer { body, cleanup } => {
                out.push(59);
                next.push(Work::Node(*body));
                next.push(Work::Node(*cleanup));
            }
            NodeKind::EndDefers { count, next: after } => {
                out.push(60);
                number(out, *count);
                next.push(Work::Node(*after));
            }
        }
        frame.work.extend(next.into_iter().rev());
    }

    /// Encodes `operation` by its name, as a host binds it, and its
    /// signature.
    fn operation(&mut self, frame: &mut Frame, operation: &Operation) {
        text(&mut frame.out, &operation.name);
        flag(&mut frame.out, operation.ordered);
        number(&mut frame.out, operation.params.len());
        for param in &operation.params {
            self.rt_type(frame, param);
        }
        self.rt_type(frame, &operation.result);
        number(&mut frame.out, operation.throws.len());
        for error in &operation.throws {
            self.rt_type(frame, error);
        }
    }

    /// Encodes `value`, a constant of the code, computed in full.
    fn value(&mut self, frame: &mut Frame, value: &Value) {
        match value {
            Value::Int(int) => {
                frame.out.push(b'i');
                text(&mut frame.out, &int.to_string());
            }
            Value::Float(float) => {
                frame.out.push(b'f');
                frame
                    .out
                    .extend_from_slice(&float.get().to_bits().to_le_bytes());
            }
            Value::Bool(value) => {
                frame.out.push(b'b');
                flag(&mut frame.out, *value);
            }
            Value::String(string) => {
                frame.out.push(b's');
                text(&mut frame.out, string);
            }
            Value::None => frame.out.push(b'n'),
            Value::Bytes(bytes) => {
                frame.out.push(b'y');
                number(&mut frame.out, bytes.len());
                frame.out.extend_from_slice(bytes);
            }
            Value::SteppedRange(range) => {
                frame.out.push(b'G');
                text(&mut frame.out, &range.by().to_string());
                self.value(frame, &Value::Range(range.bounds.clone()));
            }
            Value::Range(range) => {
                frame.out.push(b'g');
                for end in [&range.start, &range.end] {
                    match end {
                        Some(int) => {
                            frame.out.push(b'i');
                            text(&mut frame.out, &int.to_string());
                        }
                        None => frame.out.push(b'n'),
                    }
                }
                flag(&mut frame.out, range.inclusive);
            }
            Value::List(list) => {
                // A constant of the code is a literal, whose length is
                // known.
                let items = list.finished().expect("a constant list has no rest");
                frame.out.push(b'l');
                number(&mut frame.out, items.len());
                for item in items {
                    self.part(frame, item.computed());
                }
            }
            Value::Object(object) => {
                frame.out.push(b'o');
                number(&mut frame.out, object.fields().len());
                for (name, field) in object.shape().fields().iter().zip(object.fields()) {
                    self.key(frame, &name.key);
                    text(&mut frame.out, &name.written);
                    self.part(frame, field.computed());
                }
                number(&mut frame.out, object.definitions().len());
                for (key, definition) in object.definitions() {
                    text(&mut frame.out, key);
                    self.part(frame, definition.computed());
                }
            }
            Value::Marked(marked) => {
                frame.out.push(b'm');
                let name = self.mark_name(&marked.mark.id);
                text(&mut frame.out, &name);
                text(&mut frame.out, &marked.mark.shown);
                self.value(frame, &marked.value);
            }
            Value::Type(ty) => {
                frame.out.push(b't');
                self.rt_type(frame, ty);
            }
            Value::Extern(host) => {
                frame.out.push(b'x');
                let name = self.mark_name(&host.mark().id);
                text(&mut frame.out, &name);
                let identity = host.identity().as_bytes();
                number(&mut frame.out, identity.len());
                frame.out.extend_from_slice(identity);
            }
            // The checker does not make a function a constant.
            Value::Function(function) => {
                frame.out.push(b'F');
                text(&mut frame.out, function.name());
            }
        }
    }

    /// Encodes a part of a constant, which is computed.
    fn part(&mut self, frame: &mut Frame, value: Option<&Value>) {
        match value {
            Some(value) => self.value(frame, value),
            None => frame.out.push(b'?'),
        }
    }

    /// Encodes `key` by the value it stands for, not by its own encoding,
    /// which holds the numbers marks carry.
    fn key(&mut self, frame: &mut Frame, key: &Key) {
        self.value(frame, &key.to_value());
    }

    fn key_filter(&mut self, frame: &mut Frame, filter: &KeyFilter) {
        number(&mut frame.out, filter.keys.len());
        for key in &filter.keys {
            self.key(frame, key);
        }
        number(&mut frame.out, filter.tests.len());
        for tests in &filter.tests {
            match tests {
                Some(tests) => {
                    frame.out.push(b't');
                    self.type_tests(frame, tests);
                }
                None => frame.out.push(b'n'),
            }
        }
    }

    fn type_tests(&mut self, frame: &mut Frame, tests: &[TypeTest]) {
        number(&mut frame.out, tests.len());
        for test in tests {
            match test {
                TypeTest::Int => frame.out.push(0),
                TypeTest::Float => frame.out.push(1),
                TypeTest::Bool => frame.out.push(2),
                TypeTest::String => frame.out.push(3),
                TypeTest::None => frame.out.push(4),
                TypeTest::List => frame.out.push(5),
                TypeTest::Range => frame.out.push(6),
                TypeTest::Bytes => frame.out.push(14),
                TypeTest::AnyCallable => frame.out.push(15),
                TypeTest::Object => frame.out.push(7),
                TypeTest::Callable(shape) => {
                    frame.out.push(8);
                    call_shape(&mut frame.out, shape);
                }
                TypeTest::Literal(value) => {
                    frame.out.push(9);
                    self.value(frame, value);
                }
                TypeTest::Mark(mark) => {
                    frame.out.push(10);
                    let name = self.mark_name(mark);
                    text(&mut frame.out, &name);
                }
                TypeTest::Family(family) => {
                    frame.out.push(11);
                    let name = self.family_name(*family);
                    text(&mut frame.out, &name);
                }
                TypeTest::Type(ty) => {
                    frame.out.push(12);
                    self.rt_type(frame, ty);
                }
                TypeTest::Exact(ty) => {
                    frame.out.push(13);
                    self.rt_type(frame, ty);
                }
            }
        }
    }

    /// Encodes `ty`: a declared type by its name as written, the types its
    /// parameters are given, and, the first time in this encoding, its
    /// meaning.
    fn rt_type(&mut self, frame: &mut Frame, ty: &RtType) {
        self.encode_type(frame, ty, &mut HashMap::new());
    }

    // An inferred signature can have exponentially more paths than
    // distinct types. Hash each branch by its contents, whether shared
    // or not. Its allocation only identifies work we can reuse.
    fn encode_type(&mut self, frame: &mut Frame, ty: &RtType, done: &mut HashMap<Branch, Hash>) {
        let branch = ty.branch();
        let mut outer = None;
        if let Some(key) = branch {
            frame.out.push(22);
            if let Some(hash) = done.get(&key) {
                frame.out.extend_from_slice(hash);
                return;
            }
            outer = Some((std::mem::take(&mut frame.out), frame.types.len()));
        }
        match ty {
            RtType::Any => frame.out.push(0),
            RtType::Never => frame.out.push(1),
            RtType::Int => frame.out.push(2),
            RtType::Float => frame.out.push(3),
            RtType::Bool => frame.out.push(4),
            RtType::String => frame.out.push(5),
            RtType::None => frame.out.push(6),
            RtType::Range => frame.out.push(7),
            RtType::Bytes => frame.out.push(21),
            RtType::Literal(value) => {
                frame.out.push(8);
                self.value(frame, value);
            }
            RtType::List(item) => {
                frame.out.push(9);
                self.encode_type(frame, item, done);
            }
            RtType::Tuple(items) => {
                frame.out.push(10);
                number(&mut frame.out, items.len());
                for item in items.iter() {
                    self.encode_type(frame, item, done);
                }
            }
            RtType::Object(object) => {
                frame.out.push(11);
                number(&mut frame.out, object.fields.len());
                for (key, written, field) in &object.fields {
                    self.key(frame, key);
                    text(&mut frame.out, written);
                    self.encode_type(frame, field, done);
                }
                number(&mut frame.out, object.rests.len());
                for (key, value) in &object.rests {
                    self.encode_type(frame, key, done);
                    self.encode_type(frame, value, done);
                }
            }
            RtType::Callable(callable) => {
                frame.out.push(12);
                call_shape(&mut frame.out, &callable.shape);
                number(&mut frame.out, callable.params.len());
                for param in &callable.params {
                    self.encode_type(frame, param, done);
                }
                self.encode_type(frame, &callable.result, done);
            }
            RtType::Union(members) => {
                frame.out.push(13);
                number(&mut frame.out, members.len());
                for member in members.iter() {
                    self.encode_type(frame, member, done);
                }
            }
            RtType::Named(named) => {
                frame.out.push(14);
                text(&mut frame.out, &self.program.type_def(named.def).name);
                number(&mut frame.out, named.args.len());
                for arg in &named.args {
                    self.encode_type(frame, arg, done);
                }
                match frame.types.iter().position(|def| *def == named.def) {
                    Some(at) => {
                        frame.out.push(b'b');
                        number(&mut frame.out, at);
                    }
                    None => {
                        frame.types.push(named.def);
                        let program = self.program.clone();
                        let def = program.type_def(named.def);
                        match &def.kind {
                            TypeDefKind::Alias => frame.out.push(b'a'),
                            TypeDefKind::Distinct(_) => {
                                frame.out.push(if def.sealed { b's' } else { b'd' })
                            }
                            TypeDefKind::Enum(_) => frame.out.push(b'e'),
                            TypeDefKind::Extern(_) => frame.out.push(b'x'),
                            TypeDefKind::Member { family, .. } => {
                                frame.out.push(b'm');
                                text(&mut frame.out, &program.type_def(*family).name);
                            }
                        }
                        self.encode_type(frame, &def.target, done);
                    }
                }
            }
            RtType::Implicit(member) => {
                frame.out.push(15);
                text(&mut frame.out, &member.name);
                if let Some(family) = self.program.type_defs().get(member.family as usize) {
                    text(&mut frame.out, &family.name);
                } else {
                    // Standalone runtime programs can supply an implicit
                    // member without a declaration for its family.
                    text(&mut frame.out, "");
                    number(&mut frame.out, member.family as usize);
                }
                self.encode_type(frame, &member.payload, done);
            }
            RtType::AnyCallable => frame.out.push(19),
            RtType::StringMap(values) => {
                frame.out.push(20);
                self.encode_type(frame, values, done);
            }
            RtType::Type(bound) => {
                frame.out.push(16);
                self.encode_type(frame, bound, done);
            }
            RtType::Exact(exact) => {
                frame.out.push(17);
                self.encode_type(frame, exact, done);
            }
            RtType::Param(index) => {
                frame.out.push(18);
                number(&mut frame.out, *index as usize);
            }
        }
        if let (Some(key), Some((out, declarations))) = (branch, outer) {
            let hash = std::mem::replace(&mut frame.out, out).finish(false);
            frame.out.extend_from_slice(&hash);
            // A declaration encoded for the first time is a reference
            // on subsequent visits. Only cache the latter form.
            if declarations == frame.types.len() {
                done.insert(key, hash);
            }
        }
    }

    /// Encodes `coercion`: one of the program's table, which can refer to
    /// itself, the first time in this encoding.
    fn coercion(&mut self, frame: &mut Frame, coercion: &Coercion) {
        match coercion {
            Coercion::Float => frame.out.push(0),
            Coercion::Object {
                shape,
                fields,
                rests,
            } => {
                frame.out.push(1);
                number(&mut frame.out, shape.fields().len());
                for (name, field) in shape.fields().iter().zip(fields) {
                    self.key(frame, &name.key);
                    text(&mut frame.out, &name.written);
                    self.maybe_coercion(frame, field.as_deref());
                }
                number(&mut frame.out, rests.len());
                for KeptRest {
                    keys,
                    within,
                    coercion,
                } in rests
                {
                    for tests in [keys, within] {
                        match tests {
                            Some(tests) => {
                                frame.out.push(b't');
                                self.type_tests(frame, tests);
                            }
                            None => frame.out.push(b'n'),
                        }
                    }
                    self.maybe_coercion(frame, coercion.as_deref());
                }
            }
            Coercion::List(item) => {
                frame.out.push(2);
                self.coercion(frame, item);
            }
            Coercion::Tuple(items) => {
                frame.out.push(3);
                number(&mut frame.out, items.len());
                for item in items {
                    self.maybe_coercion(frame, item.as_deref());
                }
            }
            Coercion::Method => frame.out.push(4),
            Coercion::Arguments(items) => {
                frame.out.push(11);
                number(&mut frame.out, items.len());
                for item in items.iter() {
                    self.maybe_coercion(frame, item.as_deref());
                }
            }
            Coercion::Union(members) => {
                frame.out.push(5);
                number(&mut frame.out, members.len());
                for member in members {
                    self.coercion(frame, member);
                }
            }
            Coercion::Recursive(index) => {
                frame.out.push(6);
                match frame.coercions.iter().position(|seen| seen == index) {
                    Some(at) => {
                        frame.out.push(b'b');
                        number(&mut frame.out, at);
                    }
                    None => {
                        frame.out.push(b'c');
                        frame.coercions.push(*index);
                        let program = self.program.clone();
                        self.coercion(frame, program.coercion(*index));
                    }
                }
            }
            Coercion::Keep(fields) => {
                frame.out.push(7);
                number(&mut frame.out, fields.len());
                for (name, coercion) in fields {
                    text(&mut frame.out, name);
                    self.coercion(frame, coercion);
                }
            }
            Coercion::Plain(payload) => {
                frame.out.push(8);
                self.maybe_coercion(frame, payload.as_deref());
            }
            Coercion::ByShape { choices, fallback } => {
                frame.out.push(9);
                number(&mut frame.out, choices.len());
                for (shape, plan) in choices {
                    number(&mut frame.out, shape.fields().len());
                    for field in shape.fields() {
                        self.key(frame, &field.key);
                    }
                    self.maybe_coercion(frame, plan.as_deref());
                }
                self.maybe_coercion(frame, fallback.as_deref());
            }
            Coercion::UnlessMarked { tests, otherwise } => {
                frame.out.push(10);
                self.type_tests(frame, tests);
                self.coercion(frame, otherwise);
            }
            Coercion::Projected { target, plan, .. } => {
                frame.out.push(12);
                self.rt_type(frame, target);
                self.coercion(frame, plan);
            }
        }
    }

    fn maybe_coercion(&mut self, frame: &mut Frame, coercion: Option<&Coercion>) {
        match coercion {
            Some(coercion) => {
                frame.out.push(b'c');
                self.coercion(frame, coercion);
            }
            None => frame.out.push(b'n'),
        }
    }

    /// Encodes the failure a `Fail` node raises.
    fn error_kind(&mut self, frame: &mut Frame, kind: &ErrorKind) {
        let out = &mut frame.out;
        match kind {
            ErrorKind::DependsOnItself => out.push(0),
            ErrorKind::CallTooDeep => out.push(1),
            ErrorKind::Arith(arith) => {
                out.push(2);
                out.push(match arith {
                    ArithError::DivisionByZero => 0,
                    ArithError::IntTooLarge => 1,
                    ArithError::FloatOverflow => 2,
                    ArithError::IntTooLargeForFloat => 3,
                    ArithError::NegativeIntExponent => 4,
                    ArithError::ZeroToNegativePower => 5,
                    ArithError::NegativeToFractionalPower => 6,
                });
            }
            ErrorKind::IndexOutOfRange {
                index,
                sequence,
                len,
            } => {
                out.push(3);
                text(out, &index.to_string());
                out.push(sequence_tag(*sequence));
                number(out, *len);
            }
            ErrorKind::PatternLength { wanted, rest, len } => {
                out.push(4);
                number(out, *wanted);
                flag(out, *rest);
                number(out, *len);
            }
            ErrorKind::DuplicateKey { key } => {
                out.push(5);
                text(out, key);
            }
            ErrorKind::WrongThis { method, expected } => {
                out.push(6);
                text(out, method);
                text(out, expected);
            }
            ErrorKind::EqualityLoop { name } => {
                out.push(17);
                text(out, name);
            }
            ErrorKind::SliceOutOfRange {
                range,
                sequence,
                len,
            } => {
                out.push(7);
                self.value(frame, &(**range).clone().into_value());
                frame.out.push(sequence_tag(*sequence));
                number(&mut frame.out, *len);
            }
            ErrorKind::Thrown => out.push(8),
            ErrorKind::Exit(status) => {
                out.push(18);
                out.push(*status);
            }
            ErrorKind::BrokeDeclaration {
                operation,
                answer,
                allowed,
                error,
            } => {
                out.push(9);
                text(out, operation);
                text(out, answer);
                text(out, allowed.as_deref().unwrap_or(""));
                flag(out, allowed.is_some());
                flag(out, *error);
            }
            ErrorKind::NoHost { operation } => {
                out.push(10);
                text(out, operation);
            }
            ErrorKind::ForeignValue => out.push(11),
            ErrorKind::HostCall(detail) => {
                out.push(12);
                text(out, detail);
            }
            ErrorKind::Aborted(reason) => {
                out.push(13);
                flag(out, reason.is_some());
                if let Some(reason) = reason {
                    text(out, reason);
                }
            }
            ErrorKind::ArgumentNotTaken(argument) => {
                let crate::ArgumentNotTaken {
                    operation,
                    parameter,
                    position,
                    reason,
                } = &**argument;
                out.push(14);
                text(out, operation);
                text(out, parameter);
                number(out, *position);
                text(out, reason);
            }
            ErrorKind::KeyNotFound { key } => {
                out.push(15);
                text(out, key);
            }
            ErrorKind::InvalidArgument { parameter, reason } => {
                out.push(16);
                text(out, parameter);
                text(out, reason);
            }
        }
    }
}

/// For each body of `fragment`, the body it is made in, if any: found from
/// the nodes that make bodies, a `try`'s and a loop's in the body they are
/// nodes of, and a function's `up` bodies out from that, as
/// [`NodeKind::Closure`] says; a lambda's instance in the body the lambda
/// is made in.
pub(crate) fn parents(program: &Program, fragment: FragmentId) -> Vec<Option<BodyId>> {
    let code = program.fragment(fragment);
    let count = code.body_count();
    // Each body made, the body whose node makes it, and how far out from
    // that it is made.
    let mut made: Vec<(BodyId, BodyId, u32)> = Vec::new();
    let mut instances: Vec<(BodyId, BodyId)> = Vec::new();
    // Each loop's body's control, which the body does not record as its
    // entry. A loop's body is begun after the body its loop is a node of,
    // so it is found before its body is looked in.
    let mut controls: Vec<Option<NodeId>> = vec![None; count];
    for index in 0..count {
        let body = BodyId::new(index);
        let of = code.body(body);
        if let Some(lambda) = of.instance_of() {
            instances.push((body, lambda));
        }
        // The program's value is a node of its entry's root body.
        let root = (body == BodyId::ROOT && fragment == program.entry()).then(|| program.root());
        let mut work: Vec<NodeId> = (of.input_count()..of.slot_count())
            .filter_map(|slot| of.initializer(Slot::new(slot)))
            .chain(of.entry_node())
            .chain(root)
            .chain(controls[index])
            .collect();
        let mut seen = std::collections::HashSet::new();
        while let Some(id) = work.pop() {
            if !seen.insert(id) {
                continue;
            }
            let kind = &code.node(id).kind;
            match kind {
                NodeKind::Loop(looping) => {
                    made.push((looping.body, body, 0));
                    controls[looping.body.index()] = Some(looping.control);
                }
                NodeKind::Try(trying) => {
                    made.push((trying.body, body, 0));
                    made.extend(trying.catch.map(|catch| (catch, body, 0)));
                }
                NodeKind::Closure {
                    body: function, up, ..
                } => made.push((*function, body, *up)),
                _ => {}
            }
            work.extend(kind.operands());
        }
    }
    let mut parents: Vec<Option<BodyId>> = vec![None; count];
    let ancestor = |parents: &[Option<BodyId>], mut body: BodyId, up: u32| {
        for _ in 0..up {
            body = parents[body.index()]?;
        }
        Some(body)
    };
    // Until nothing more is found: a body made `up` bodies out needs the
    // bodies around the one that makes it found first.
    loop {
        let mut changed = false;
        for (child, maker, up) in &made {
            if parents[child.index()].is_none()
                && let Some(parent) = ancestor(&parents, *maker, *up)
                && parent != *child
            {
                parents[child.index()] = Some(parent);
                changed = true;
            }
        }
        for (instance, lambda) in &instances {
            if parents[instance.index()].is_none()
                && let Some(parent) = parents[lambda.index()]
            {
                parents[instance.index()] = Some(parent);
                changed = true;
            }
        }
        if !changed {
            return parents;
        }
    }
}

/// Writes `value` in a fixed width.
fn number(out: &mut Encoding, value: usize) {
    out.extend_from_slice(&(value as u64).to_le_bytes());
}

fn flag(out: &mut Encoding, value: bool) {
    out.push(u8::from(value));
}

/// Writes `value`, after its length.
fn text(out: &mut Encoding, value: &str) {
    number(out, value.len());
    out.extend_from_slice(value.as_bytes());
}

/// Writes the parts of a function made from a body, before the body's
/// identity: its name, which its debug form shows, and whether it is bound
/// to an object.
fn closure(out: &mut Encoding, name: &str, bound: bool) {
    out.push(35);
    text(out, name);
    flag(out, bound);
}

fn call_shape(out: &mut Encoding, shape: &CallShape) {
    flag(out, shape.ordered);
    number(out, shape.params.len());
    for param in &shape.params {
        flag(out, param.default);
        flag(out, param.rest);
        flag(out, param.escaping);
        flag(out, param.call_only);
    }
}

/// Writes which of `args` are given, and arranges for those given to be
/// encoded, in order.
fn arguments(out: &mut Encoding, next: &mut Vec<Work>, args: &[Option<SlotRef>]) {
    number(out, args.len());
    for arg in args {
        flag(out, arg.is_some());
        next.extend(arg.map(Work::Slot));
    }
}

fn num_kind(out: &mut Encoding, kind: NumKind) {
    out.push(match kind {
        NumKind::Int => 0,
        NumKind::Float => 1,
    });
}

fn arith_op(op: ArithOp) -> u8 {
    match op {
        ArithOp::Add => 0,
        ArithOp::Sub => 1,
        ArithOp::Mul => 2,
        ArithOp::Div => 3,
        ArithOp::FloorDiv => 4,
        ArithOp::Rem => 5,
        ArithOp::Pow => 6,
    }
}

fn cmp_op(op: CmpOp) -> u8 {
    match op {
        CmpOp::Eq => 0,
        CmpOp::Ne => 1,
        CmpOp::Lt => 2,
        CmpOp::Le => 3,
        CmpOp::Gt => 4,
        CmpOp::Ge => 5,
    }
}

fn cmp_kind(kind: CmpKind) -> u8 {
    match kind {
        CmpKind::Int => 0,
        CmpKind::Float => 1,
        CmpKind::IntFloat => 2,
        CmpKind::FloatInt => 3,
        CmpKind::Number => 4,
        CmpKind::Bool => 5,
        CmpKind::String => 6,
        CmpKind::Deep => 7,
    }
}

fn sequence_tag(sequence: Sequence) -> u8 {
    match sequence {
        Sequence::List => 0,
        Sequence::String => 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_encodings_preserve_the_exact_hash_across_batch_boundaries() {
        let size = Encoding::BATCH;
        let input: Vec<_> = (0..size * 8 + 99).map(|i| (i % 251) as u8).collect();
        for n in [1, INLINE, INLINE + 1, size - 1, size, size + 1, input.len()] {
            let mut code = Encoding::code();
            let mut value = Fingerprint::new();
            value.write(&[VERSION]);
            for chunk in input.chunks(n) {
                if n == 1 {
                    code.push(chunk[0]);
                } else {
                    code.extend_from_slice(chunk);
                }
                value.write(chunk);
                assert!(code.bytes.len() <= size);
            }
            value.make_local();
            let bytes = [&[VERSION][..], &input].concat();
            assert_eq!(code.finish(false), hash_bytes(&bytes, false));
            assert_eq!(value.finish(), hash_bytes(&bytes, true));
        }
    }

    /// The tags each function of this file writes first in the arms of its
    /// `match`es, as `Kind => out.push(3)` or `Kind => { …; out.push(3); … }`,
    /// by the function's name, in order.
    fn arm_tags(source: &str) -> Vec<(String, Vec<u32>)> {
        let mut found: Vec<(String, Vec<u32>)> = Vec::new();
        for line in source.lines() {
            let trimmed = line.trim_start();
            if let Some(rest) = trimmed
                .strip_prefix("fn ")
                .or_else(|| trimmed.strip_prefix("pub fn "))
                .or_else(|| trimmed.strip_prefix("pub(crate) fn "))
            {
                let name = rest.split(['(', '<']).next().unwrap_or("").to_owned();
                found.push((name, Vec::new()));
            }
        }
        // Each function's text, from its `fn` to the next.
        let mut starts: Vec<usize> = Vec::new();
        for (name, _) in &found {
            let at = [format!("fn {name}("), format!("fn {name}<")]
                .iter()
                .filter_map(|head| source.find(head.as_str()))
                .min()
                .expect("each function is found");
            starts.push(at);
        }
        for index in 0..found.len() {
            let end = starts
                .iter()
                .copied()
                .filter(|at| *at > starts[index])
                .min()
                .unwrap_or(source.len());
            let text = &source[starts[index]..end];
            // Each arm's text runs to the next arm's `=>`; its tag is the
            // first number it writes, after whatever it binds first.
            let arms: Vec<&str> = text.split("=>").skip(1).collect();
            for arm in arms {
                let mut rest = arm;
                while let Some(at) = rest.find("out.push(") {
                    rest = &rest[at + "out.push(".len()..];
                    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
                    if !digits.is_empty() && rest[digits.len()..].starts_with(')') {
                        found[index].1.push(digits.parse().expect("digits"));
                        break;
                    }
                }
            }
        }
        found
    }

    #[test]
    fn each_kind_has_a_tag_of_its_own() {
        // Two kinds with one tag could give two different things one
        // identity, as `EqualityLoop` and `ArgumentNotTaken` did.
        let source = include_str!("identity.rs");
        let source = &source[..source.find("#[cfg(test)]").expect("the tests are last")];
        let tags = arm_tags(source);
        let error_kinds = tags
            .iter()
            .find(|(name, _)| name == "error_kind")
            .expect("errors are encoded");
        assert!(error_kinds.1.len() > 10, "the scan finds the tags");
        for (name, tags) in &tags {
            let mut seen: Vec<u32> = Vec::new();
            for tag in tags {
                // `Builtin` and `BuiltinMany` are one call of a primitive,
                // whose name, written next, fixes how many operands it
                // takes: the same call, so the same tag.
                let shared = name == "node" && *tag == 49;
                assert!(
                    shared || !seen.contains(tag),
                    "`{name}` writes the tag {tag} twice"
                );
                seen.push(*tag);
            }
        }
    }

    #[test]
    fn the_hash_is_blake3_of_256_bits_with_its_first_bit_for_locality() {
        // BLAKE3 of the empty input, as its specification gives it:
        // af1349b9 f5f9a1a6 a0404dea 36dcc949 9bcb25c9 adc112b7 cc9a93ca
        // e41f3262, whose first bit is set, and so cleared.
        let empty = [
            0xaf, 0x13, 0x49, 0xb9, 0xf5, 0xf9, 0xa1, 0xa6, 0xa0, 0x40, 0x4d, 0xea, 0x36, 0xdc,
            0xc9, 0x49, 0x9b, 0xcb, 0x25, 0xc9, 0xad, 0xc1, 0x12, 0xb7, 0xcc, 0x9a, 0x93, 0xca,
            0xe4, 0x1f, 0x32, 0x62,
        ];
        let portable = hash_bytes(b"", false);
        assert_eq!(portable[0], 0x2f);
        assert_eq!(portable[1..], empty[1..]);
        assert!(!is_local(&portable));
        let local = hash_bytes(b"", true);
        assert_eq!(local, empty);
        assert!(is_local(&local));
        let mut parts = Fingerprint::new();
        parts.write(b"");
        assert_eq!(parts.finish(), portable);
        let mut parts = Fingerprint::new();
        parts.write_hash(&local);
        assert!(is_local(&parts.finish()));
    }
}
