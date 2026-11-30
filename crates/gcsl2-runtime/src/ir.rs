//! The intermediate representation the evaluator runs.
//!
//! The checker lowers a syntax tree to a [`Program`]: a flat list of nodes
//! that refer to each other by [`NodeId`]. By then every operation has been
//! resolved to the types it works on, and every conversion between types is
//! an explicit node, so the evaluator never decides what an operator means.
//! A program holds no syntax tree, only spans into the source, so it can be
//! shared between threads.
//!
//! # Bodies and frames
//!
//! A program's code is divided into [`Body`]s: the file is one, and so is
//! the body of each loop, which runs once per iteration. Each run of a body
//! gets a frame of its own, holding a slot for each of the body's bindings.
//! A body's frame knows the frame of the body around it, so code reads a
//! slot of an enclosing body by counting how many bodies out it is: see
//! [`SlotRef`]. Every node belongs to one body and runs in that body's
//! frames.

use std::sync::Arc;

use gcsl2_diagnostics::Span;

use crate::value::{Shape, Value};

/// Identifies a node in a [`Program`].
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct NodeId(u32);

/// Identifies a [`Body`] in a [`Program`].
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct BodyId(u32);

impl BodyId {
    /// The file's body, which the program's root runs in.
    pub const ROOT: BodyId = BodyId(0);

    fn index(self) -> usize {
        self.0 as usize
    }
}

/// Identifies a slot of a [`Body`]: where the value of a binding, or of one
/// assignment to it, is kept while a run of the body lasts.
///
/// Every slot holds a value that is computed when it is first needed, by
/// its initializer, and at most once. Assigning to a mutable binding does
/// not change a slot; it gives the binding a new one. A body's first slots
/// can be inputs instead, which have no initializer: whatever runs the body
/// gives them their values, as a loop gives each iteration its item.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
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
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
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

/// A body of code: its slots, of which the first `inputs` are inputs, and
/// the initializer of each other slot.
#[derive(Clone, Debug, Default)]
pub struct Body {
    inputs: u32,
    initializers: Vec<NodeId>,
}

impl Body {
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
}

/// Where a field of a new object comes from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FieldSource {
    /// A slot, of the frame the object is made in or one around it.
    Slot(SlotRef),
    /// Field `field` of spread `spread`, counting the object's spreads from
    /// zero.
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
    Object,
    /// One value: an integer, a string or a boolean.
    Literal(Value),
}

/// What a node computes.
#[derive(Clone, Debug)]
pub enum NodeKind {
    /// A constant.
    Const(Value),
    /// The negation of a number.
    Neg(NumKind, NodeId),
    /// An integer converted to the nearest float.
    IntToFloat(NodeId),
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
    /// Two strings joined.
    Join(NodeId, NodeId),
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
    /// A value that is never computed, such as that of a branch that
    /// always leaves its loop. The checker guarantees that nothing needs
    /// it.
    Unreachable,
}

impl NodeKind {
    /// The nodes this one computes from, in the order they are first
    /// evaluated. An operation that can stop early, such as `And`, might
    /// not evaluate them all.
    pub fn operands(&self) -> impl DoubleEndedIterator<Item = NodeId> + '_ {
        let (first, second, rest): (_, _, &[NodeId]) = match self {
            NodeKind::Const(_) | NodeKind::Load(_) | NodeKind::Unreachable => (None, None, &[]),
            NodeKind::If {
                condition,
                branches,
            } => (Some(*condition), None, branches),
            NodeKind::Neg(_, operand)
            | NodeKind::IntToFloat(operand)
            | NodeKind::Not(operand)
            | NodeKind::Is(_, operand)
            | NodeKind::Field(operand, _) => (Some(*operand), None, &[]),
            NodeKind::Object(object) => (None, None, &object.spreads),
            NodeKind::Arith(_, _, lhs, rhs)
            | NodeKind::Compare(_, _, lhs, rhs)
            | NodeKind::And(lhs, rhs)
            | NodeKind::Or(lhs, rhs)
            | NodeKind::Join(lhs, rhs) => (Some(*lhs), Some(*rhs), &[]),
            NodeKind::Chain(operands, _) => (None, None, operands),
            NodeKind::Interpolate { values, .. } => (None, None, values),
        };
        first.into_iter().chain(second).chain(rest.iter().copied())
    }
}

/// A program the evaluator can run.
///
/// Programs are built by the checker, which guarantees that every operation
/// is given operands of the kinds it names. The evaluator relies on that.
#[derive(Clone, Debug)]
pub struct Program {
    nodes: Vec<Node>,
    bodies: Vec<Body>,
    root: NodeId,
}

impl Program {
    /// The node whose value is the program's. It runs in
    /// [`BodyId::ROOT`].
    pub fn root(&self) -> NodeId {
        self.root
    }

    /// The node `id` identifies.
    pub fn node(&self, id: NodeId) -> &Node {
        &self.nodes[id.0 as usize]
    }

    /// The body `id` identifies.
    pub fn body(&self, id: BodyId) -> &Body {
        &self.bodies[id.index()]
    }
}

/// Builds a [`Program`] node by node. A node can only refer to nodes and
/// slots added before it, and a slot only to a node added before it, so a
/// program never has a cycle.
///
/// Nodes and slots are added to the innermost body being built: the root
/// body at first, and the body most recently begun after
/// [`begin_body`](Self::begin_body). A node's operands must belong to its
/// own body.
#[derive(Debug)]
pub struct ProgramBuilder {
    nodes: Vec<Node>,
    /// The body each node belongs to.
    node_bodies: Vec<BodyId>,
    bodies: Vec<Body>,
    /// The bodies being built, innermost last.
    open: Vec<BodyId>,
}

impl Default for ProgramBuilder {
    fn default() -> Self {
        Self {
            nodes: Vec::new(),
            node_bodies: Vec::new(),
            bodies: vec![Body::default()],
            open: vec![BodyId::ROOT],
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
        let len = self.nodes.len();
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
            NodeKind::Load(slot) => self.check_slot(*slot),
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
                for source in &object.fields {
                    match *source {
                        FieldSource::Slot(slot) => self.check_slot(slot),
                        FieldSource::Spread { spread, .. } => assert!(
                            (spread as usize) < object.spreads.len(),
                            "a field comes from one of the object's spreads"
                        ),
                    }
                }
            }
            _ => {}
        }
        let id = NodeId(u32::try_from(len).expect("too many nodes"));
        self.nodes.push(Node { kind, span });
        self.node_bodies.push(body);
        id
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
            (initializer.0 as usize) < self.nodes.len()
                && self.node_bodies[initializer.0 as usize] == body,
            "initializers must be added first, to the same body"
        );
        let body = &mut self.bodies[body.index()];
        let slot = Slot::new(body.slot_count());
        body.initializers.push(initializer);
        slot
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
            initializers: Vec::new(),
        });
        self.open.push(id);
        id
    }

    /// Ends the current body, so that nodes are added to the one around it
    /// again, and returns it.
    ///
    /// # Panics
    ///
    /// If the current body is the root.
    pub fn end_body(&mut self) -> BodyId {
        assert!(self.open.len() > 1, "the root body cannot be ended");
        self.open.pop().expect("checked above")
    }

    /// The finished program, whose value is `root`'s.
    ///
    /// # Panics
    ///
    /// If `root` is not a node of the root body, or a body is still open.
    pub fn finish(self, root: NodeId) -> Program {
        assert_eq!(self.open.len(), 1, "every body must be ended");
        assert!(
            (root.0 as usize) < self.nodes.len()
                && self.node_bodies[root.0 as usize] == BodyId::ROOT,
            "root must be a node of the root body"
        );
        Program {
            nodes: self.nodes,
            bodies: self.bodies,
            root,
        }
    }
}
