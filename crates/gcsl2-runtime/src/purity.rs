//! Host requirements of checked bodies, solved after linking fragments.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet, VecDeque};

use crate::identity::parents;
use crate::ir::{
    BodyId, Coercion, DefinitionSource, Dynamic, FieldSource, FragmentId, ListSource, NodeId,
    NodeKind, Program, Slot, SlotRef,
};

type Body = (FragmentId, BodyId);
type Node = (Body, NodeId);
type Input = (Body, Slot);

/// Which part of an object a read takes.
#[derive(Clone, Copy)]
enum Part<'k> {
    /// A field, by its position or its key.
    Field(Result<u32, &'k crate::Key>),
    /// A definition of a kind other than `fn`, by its kinded key.
    Definition(&'k str),
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct Demand {
    input: Input,
    usage: Usage,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum Usage {
    Look,
    Complete,
    Invoke,
}

#[derive(Clone, Default)]
struct Effect {
    host: bool,
    demands: HashSet<Demand>,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum Query {
    Body(Body),
    Default(Demand),
    Callable(Body),
}

impl Effect {
    fn grow(&mut self, other: Self) -> bool {
        let prior = (self.host, self.demands.len());
        self.host |= other.host;
        self.demands.extend(other.demands);
        prior != (self.host, self.demands.len())
    }
}

/// A program's inferred facts, filled only for bodies a host asks about.
#[derive(Default)]
pub(crate) struct Purities {
    effects: HashMap<Query, Effect>,
    callers: HashMap<Query, HashSet<Query>>,
    parents: HashMap<FragmentId, Vec<Option<BodyId>>>,
}

#[derive(Clone, Default, PartialEq, Eq, Hash)]
struct Args {
    supplied: Option<Vec<Option<Input>>>,
    receiver: Option<Input>,
    state: Option<Input>,
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum Need {
    Value(Node),
    Outer(Node),
    Slot(Input, Usage),
    Invoke(Node, Args),
}

impl Purities {
    pub(crate) fn is_pure(&mut self, program: &Program, root: Body, bound: bool) -> bool {
        let query = Query::Callable(root);
        let mut queue = VecDeque::new();
        let mut queued = HashSet::new();
        if let Entry::Vacant(entry) = self.effects.entry(query) {
            entry.insert(Effect::default());
            queue.push_back(query);
            queued.insert(query);
        }
        while let Some(current) = queue.pop_front() {
            queued.remove(&current);
            let mut walk = Walk {
                program,
                purities: self,
                owner: current,
                todo: Vec::new(),
                seen: HashSet::new(),
                auxiliary: HashSet::new(),
                effect: Effect::default(),
                queue: &mut queue,
                queued: &mut queued,
            };
            match current {
                Query::Body(body) => {
                    if let Some(entry) = program.body(body).entry_node() {
                        walk.todo.push(Need::Value((body, entry)));
                    } else {
                        walk.effect.host = true;
                    }
                }
                Query::Callable(body) => walk.apply(body, Args::default()),
                Query::Default(default) => walk.todo.push(Need::Slot(default.input, default.usage)),
            }
            walk.collect();
            let effect = walk.effect;
            if self.effects.get_mut(&current).unwrap().grow(effect)
                && let Some(callers) = self.callers.get(&current)
            {
                for &caller in callers {
                    if queued.insert(caller) {
                        queue.push_back(caller);
                    }
                }
            }
        }
        let summary = &self.effects[&query];
        !summary.host
            && summary.demands.iter().all(|demand| {
                let (body, slot) = demand.input;
                body == root && demand.usage != Usage::Invoke && !(bound && slot.index() == 0)
            })
    }
}

struct Walk<'a> {
    program: &'a Program,
    purities: &'a mut Purities,
    owner: Query,
    todo: Vec<Need>,
    seen: HashSet<Need>,
    auxiliary: HashSet<Body>,
    effect: Effect,
    queue: &'a mut VecDeque<Query>,
    queued: &'a mut HashSet<Query>,
}

impl Walk<'_> {
    fn slot(&mut self, (fragment, mut body): Body, slot: SlotRef) -> Input {
        if slot.up != 0 {
            let parents = self
                .purities
                .parents
                .entry(fragment)
                .or_insert_with(|| parents(self.program, fragment));
            for _ in 0..slot.up {
                let Some(parent) = parents[body.index()] else {
                    self.effect.host = true;
                    break;
                };
                body = parent;
            }
        }
        ((fragment, body), slot.slot)
    }

    fn global(&self, fragment: FragmentId, global: crate::ir::GlobalId) -> Input {
        let global = self.program.global(self.program.linked(fragment, global));
        ((global.fragment, BodyId::ROOT), global.slot)
    }

    fn collect(&mut self) {
        while let Some(need) = self.todo.pop() {
            if !self.seen.insert(need.clone()) {
                continue;
            }
            match need {
                Need::Value(at) => self.value(at),
                Need::Outer(at) => self.outer(at),
                Need::Slot(slot, usage) => self.use_slot(slot, usage),
                Need::Invoke(at, args) => self.invoke(at, args),
            }
        }
    }

    /// The outside of a list or an object can be needed without its parts.
    fn outer(&mut self, (body, node): Node) {
        let code = self.program.fragment(body.0);
        match &code.node(node).kind {
            NodeKind::Object(object) => {
                self.todo
                    .extend(object.spreads.iter().map(|&node| Need::Outer((body, node))));
                self.todo
                    .extend(object.keys.iter().map(|&node| Need::Value((body, node))));
            }
            NodeKind::List(list) => self
                .todo
                .extend(list.spreads.iter().map(|&node| Need::Outer((body, node)))),
            NodeKind::Join(crate::ir::JoinKind::List, left, right) => self
                .todo
                .extend([Need::Outer((body, *left)), Need::Outer((body, *right))]),
            NodeKind::Guarded(nodes) => {
                if let Some((&last, guards)) = nodes.split_last() {
                    self.todo.push(Need::Outer((body, last)));
                    self.todo
                        .extend(guards.iter().map(|&node| Need::Value((body, node))));
                }
            }
            NodeKind::Load(slot) => {
                let input = self.slot(body, *slot);
                if let Some(node) = self.program.body(input.0).initializer(input.1) {
                    self.todo.push(Need::Outer((input.0, node)));
                } else {
                    self.use_slot(input, Usage::Look);
                }
            }
            NodeKind::Global(global) => {
                let input = self.global(body.0, *global);
                if let Some(node) = self.program.body(input.0).initializer(input.1) {
                    self.todo.push(Need::Outer((input.0, node)));
                }
            }
            NodeKind::Mark(value, _) => self.todo.push(Need::Outer((body, *value))),
            // Stripping a mark does not demand the payload's contents.
            // Converting list items also leaves them lazy, even when a
            // prelude method introduces the conversion through a bound.
            NodeKind::Coerce(value, plan)
                if matches!(**plan, Coercion::Plain(None) | Coercion::List(_)) =>
            {
                self.todo.push(Need::Outer((body, *value)));
            }
            _ => self.todo.push(Need::Value((body, node))),
        }
    }

    /// A field of a statically known object's shape. Dynamic entries or
    /// a spread that can replace it are left to the general case.
    fn field(&mut self, at: Node, key: Result<u32, &crate::Key>) -> Option<Input> {
        self.part(at, Part::Field(key))
    }

    /// The slot that holds `part` of the object node `at` gives, if it can
    /// be followed there.
    fn part(&mut self, mut at: Node, part: Part<'_>) -> Option<Input> {
        let mut seen = HashSet::new();
        while seen.insert(at) {
            let (body, node) = at;
            let kind = &self.program.fragment(body.0).node(node).kind;
            let input = match kind {
                NodeKind::Load(slot) => self.slot(body, *slot),
                NodeKind::Global(global) => self.global(body.0, *global),
                NodeKind::Guarded(nodes) => {
                    at.1 = *nodes.last()?;
                    continue;
                }
                NodeKind::Mark(node, _) => {
                    at.1 = *node;
                    continue;
                }
                NodeKind::Object(object) => {
                    let slot = match part {
                        Part::Field(_) if !object.dynamic.is_empty() => return None,
                        Part::Field(key) => {
                            let index = match key {
                                Ok(index) => index as usize,
                                Err(key) => object.shape.position(key)?,
                            };
                            let FieldSource::Slot(slot) = *object.fields.get(index)? else {
                                return None;
                            };
                            slot
                        }
                        // The last source of the key, which the others
                        // give way to.
                        Part::Definition(key) => match object
                            .definitions()
                            .iter()
                            .rev()
                            .find(|(own, _)| &**own == key)?
                            .1
                        {
                            DefinitionSource::Slot(slot) => slot,
                            DefinitionSource::Spread(_) => return None,
                        },
                    };
                    return Some(self.slot(body, slot));
                }
                _ => return None,
            };
            at = (input.0, self.program.body(input.0).initializer(input.1)?);
        }
        None
    }

    fn use_slot(&mut self, input: Input, usage: Usage) {
        let (body, slot) = input;
        if slot.index() >= self.program.body(body).slot_count() {
            self.effect.host = true;
            return;
        }
        if let Some(node) = self.program.body(body).initializer(slot) {
            self.todo.push(match usage {
                Usage::Look => Need::Outer((body, node)),
                Usage::Complete => Need::Value((body, node)),
                Usage::Invoke => Need::Invoke((body, node), Args::default()),
            });
        } else {
            self.demand(Demand { input, usage });
        }
    }

    fn demand(&mut self, demand: Demand) {
        if self.auxiliary.contains(&demand.input.0) {
            self.effect.host |= demand.usage == Usage::Invoke;
        } else {
            self.effect.demands.insert(demand);
        }
    }

    fn value(&mut self, (body, node): Node) {
        let kind = &self.program.fragment(body.0).node(node).kind;
        if let NodeKind::BuiltinMany(crate::Builtin::DataDecode, _) = kind {
            // The target may only be known at runtime. As with an
            // ordinary call, even a pure-looking reader can need its
            // host through the selected constructor.
            for (_, ctor) in &self.program.data_constructors {
                if let crate::types::DataConstructor::Checked { function, .. } = ctor {
                    let global = self.program.global(*function);
                    self.invoke_slot(
                        ((global.fragment, BodyId::ROOT), global.slot),
                        Args {
                            supplied: Some(vec![None]),
                            ..Args::default()
                        },
                    );
                }
            }
        }
        if let NodeKind::BuiltinMany(crate::Builtin::InspectExplain, inputs) = kind {
            self.todo.push(Need::Invoke(
                (body, inputs[0]),
                Args {
                    supplied: Some(Vec::new()),
                    ..Args::default()
                },
            ));
            return;
        }
        let projection = match kind {
            NodeKind::Field(object, index) => Some((*object, Ok(*index))),
            NodeKind::FieldNamed { object, name, .. } => Some((*object, Err(name))),
            _ => None,
        };
        if let Some((object, key)) = projection
            && let Some(field) = self.field((body, object), key)
        {
            self.todo.push(Need::Outer((body, object)));
            self.todo.push(Need::Slot(field, Usage::Complete));
            return;
        }
        if let Some((builtin, inputs)) = match kind {
            NodeKind::Builtin(builtin, input) => Some((builtin, std::slice::from_ref(input))),
            NodeKind::BuiltinMany(builtin, inputs) => Some((builtin, inputs.as_ref())),
            _ => None,
        } {
            self.todo
                .extend(inputs.iter().enumerate().filter_map(|(index, input)| {
                    let node = (body, *input);
                    match builtin.need(index) {
                        crate::Need::Lazy => None,
                        crate::Need::Look => Some(Need::Outer(node)),
                        _ => Some(Need::Value(node)),
                    }
                }));
            return;
        }
        self.todo
            .extend(kind.operands().map(|node| Need::Value((body, node))));
        match kind {
            NodeKind::Load(slot) => {
                let input = self.slot(body, *slot);
                self.use_slot(input, Usage::Complete);
            }
            NodeKind::Global(global) => {
                self.use_slot(self.global(body.0, *global), Usage::Complete)
            }
            NodeKind::Call { callee, args } | NodeKind::CallInPlace { callee, args, .. } => {
                let supplied = args
                    .iter()
                    .map(|slot| slot.map(|slot| self.slot(body, slot)))
                    .collect();
                let state = match kind {
                    NodeKind::CallInPlace { state, .. } => Some(self.slot(body, *state)),
                    _ => None,
                };
                self.todo.push(Need::Invoke(
                    (body, *callee),
                    Args {
                        supplied: Some(supplied),
                        receiver: None,
                        state,
                    },
                ));
            }
            NodeKind::Operation { op, inputs } => {
                self.effect.host |= self.program.operation_needs_host(*op);
                for slot in inputs {
                    let input = self.slot(body, *slot);
                    self.todo.push(Need::Slot(input, Usage::Complete));
                }
            }
            NodeKind::List(list) => {
                for item in &list.items {
                    if let ListSource::Slot(slot) = item {
                        let input = self.slot(body, *slot);
                        self.todo.push(Need::Slot(input, Usage::Complete));
                    }
                }
            }
            NodeKind::Object(object) => {
                let slots = object
                    .fields
                    .iter()
                    .filter_map(|field| match field {
                        FieldSource::Slot(slot) => Some(*slot),
                        _ => None,
                    })
                    .chain(object.dynamic.iter().filter_map(|item| match item {
                        Dynamic::Entry { value, .. } => Some(*value),
                        _ => None,
                    }));
                for slot in slots {
                    let input = self.slot(body, slot);
                    self.todo.push(Need::Slot(input, Usage::Complete));
                }
            }
            NodeKind::Loop(looping) => {
                let inner = (body.0, looping.body);
                self.auxiliary.insert(inner);
                self.todo.push(Need::Value((inner, looping.control)));
                self.todo.extend(
                    looping
                        .exits
                        .iter()
                        .flat_map(|exit| exit.carried.iter().copied().chain(exit.value))
                        .map(|slot| Need::Slot((inner, slot), Usage::Complete)),
                );
                for slot in &looping.initial {
                    let input = self.slot(body, *slot);
                    self.todo.push(Need::Slot(input, Usage::Complete));
                }
            }
            NodeKind::Try(trying) => {
                for inner in std::iter::once(trying.body).chain(trying.catch) {
                    let inner = (body.0, inner);
                    self.auxiliary.insert(inner);
                    if let Some(entry) = self.program.body(inner).entry_node() {
                        self.todo.push(Need::Value((inner, entry)));
                    }
                }
            }
            _ => {}
        }
    }

    fn invoke(&mut self, (body, node): Node, mut args: Args) {
        match &self.program.fragment(body.0).node(node).kind {
            NodeKind::Closure {
                body: target, this, ..
            } => {
                args.receiver = args
                    .receiver
                    .or_else(|| this.map(|slot| self.slot(body, slot)));
                self.apply((body.0, *target), args);
            }
            NodeKind::Specialize { body: target, .. } => {
                let home = self.program.specialization_fragment(body.0, node);
                self.apply((home, *target), args);
            }
            NodeKind::Bind(function, receiver) => {
                args.receiver = Some(self.slot(body, *receiver));
                self.todo.push(Need::Invoke((body, *function), args));
            }
            NodeKind::Coerce(function, coercion)
                if matches!(
                    &**coercion,
                    Coercion::Method | Coercion::Arguments(_) | Coercion::Plain(None)
                ) =>
            {
                self.todo.push(Need::Invoke((body, *function), args));
            }
            NodeKind::Field(object, index) => {
                if let Some(input) = self.field((body, *object), Ok(*index)) {
                    self.invoke_slot(input, args);
                } else {
                    self.effect.host = true;
                }
            }
            NodeKind::FieldNamed { object, name, .. } => {
                if let Some(input) = self.field((body, *object), Err(name)) {
                    self.invoke_slot(input, args);
                } else {
                    self.effect.host = true;
                }
            }
            NodeKind::Definition { object, key } => {
                if let Some(input) = self.part((body, *object), Part::Definition(key)) {
                    self.invoke_slot(input, args);
                } else {
                    self.effect.host = true;
                }
            }
            NodeKind::Load(slot) => {
                let input = self.slot(body, *slot);
                self.invoke_slot(input, args);
            }
            NodeKind::Global(global) => self.invoke_slot(self.global(body.0, *global), args),
            NodeKind::If { branches, .. } => self.todo.extend(
                branches
                    .iter()
                    .map(|&node| Need::Invoke((body, node), args.clone())),
            ),
            NodeKind::Match { arms, .. } => self.todo.extend(
                arms.iter()
                    .map(|&node| Need::Invoke((body, node), args.clone())),
            ),
            NodeKind::Guarded(nodes) => {
                if let Some(&last) = nodes.last() {
                    self.todo.push(Need::Invoke((body, last), args));
                }
            }
            // A call is only ever made of a value narrowed to a callable, so
            // `none`, as an optional callable's default, is never called;
            // and a method found while the program runs that is given a
            // value of the wrong type fails, which needs no host.
            NodeKind::Unreachable | NodeKind::Const(crate::Value::None) | NodeKind::Fail(_) => {}
            _ => self.effect.host = true,
        }
    }

    fn invoke_slot(&mut self, input: Input, args: Args) {
        if let Some(node) = self.program.body(input.0).initializer(input.1) {
            self.todo.push(Need::Invoke((input.0, node), args));
        } else {
            // A symbolic invocation does not retain argument bindings. Its
            // eventual target may read any argument supplied at this site.
            self.todo.extend(
                args.supplied
                    .into_iter()
                    .flatten()
                    .flatten()
                    .chain(args.receiver)
                    .chain(args.state)
                    .map(|slot| Need::Slot(slot, Usage::Complete)),
            );
            self.demand(Demand {
                input,
                usage: Usage::Invoke,
            });
        }
    }

    fn require(&mut self, query: Query) -> Effect {
        self.purities
            .callers
            .entry(query)
            .or_default()
            .insert(self.owner);
        match self.purities.effects.entry(query) {
            Entry::Occupied(effect) => effect.get().clone(),
            Entry::Vacant(entry) => {
                entry.insert(Effect::default());
                self.queued.insert(query);
                self.queue.push_back(query);
                Effect::default()
            }
        }
    }

    fn apply(&mut self, callee: Body, args: Args) {
        let effect = self.require(Query::Body(callee));
        self.effect.host |= effect.host;
        let code = self.program.body(callee);
        let mut demands: Vec<_> = effect.demands.into_iter().collect();
        let mut defaults = HashSet::new();
        while let Some(demand) = demands.pop() {
            let (owner, input) = demand.input;
            if owner != callee {
                self.demand(demand);
                continue;
            }
            let index = input.index();
            let given = if code.is_method() && index == 0 {
                args.receiver
            } else if code.is_stateful() && index + 1 == code.input_count() {
                args.state
            } else {
                args.supplied
                    .as_ref()
                    .and_then(|supplied| supplied.get(index - usize::from(code.is_method())))
                    .copied()
                    .flatten()
            };
            if let Some(given) = given {
                self.todo.push(Need::Slot(given, demand.usage));
            } else if let Some(slot) = code.default_for(index) {
                let default = Demand {
                    input: (callee, slot),
                    usage: demand.usage,
                };
                if defaults.insert(default) {
                    let effect = self.require(Query::Default(default));
                    self.effect.host |= effect.host;
                    demands.extend(effect.demands);
                }
            } else if matches!(self.owner, Query::Callable(_)) && args.supplied.is_none() {
                self.demand(demand);
            } else if demand.usage == Usage::Invoke
                || args.supplied.is_some() && code.is_method() && index == 0
            {
                self.effect.host = true;
            }
        }
    }
}
