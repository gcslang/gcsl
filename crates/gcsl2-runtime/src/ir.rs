//! The intermediate representation the evaluator runs.
//!
//! The checker lowers a syntax tree to a [`Program`]: a flat list of nodes
//! that refer to each other by [`NodeId`]. By then every operation has been
//! resolved to the types it works on, and every conversion between types is
//! an explicit node, so the evaluator never decides what an operator means.
//! A program holds no syntax tree, only spans into the source, so it can be
//! shared between threads.

use std::sync::Arc;

use gcsl2_diagnostics::Span;

use crate::value::{Shape, Value};

/// Identifies a node in a [`Program`].
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct NodeId(u32);

/// Identifies a binding's slot in a [`Program`]: where the value of a
/// binding, or of one assignment to it, is kept while the program runs.
///
/// Every slot holds a value that is computed when it is first needed, by
/// its initializer, and at most once. Assigning to a mutable binding does
/// not change a slot; it gives the binding a new one.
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

/// Where a field of a new object comes from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FieldSource {
    /// A slot of the frame the object is made in.
    Slot(Slot),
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
    Load(Slot),
    /// A new object.
    Object(ObjectNode),
    /// The field at an index of an object, computed if it has not been.
    Field(NodeId, u32),
}

impl NodeKind {
    /// The nodes this one computes from, in the order they are first
    /// evaluated. An operation that can stop early, such as `And`, might
    /// not evaluate them all.
    pub fn operands(&self) -> impl DoubleEndedIterator<Item = NodeId> + '_ {
        let (first, second, rest): (_, _, &[NodeId]) = match self {
            NodeKind::Const(_) | NodeKind::Load(_) => (None, None, &[]),
            NodeKind::Neg(_, operand)
            | NodeKind::IntToFloat(operand)
            | NodeKind::Not(operand)
            | NodeKind::Field(operand, _) => (Some(*operand), None, &[]),
            NodeKind::Object(object) => (None, None, &object.spreads),
            NodeKind::Arith(_, _, lhs, rhs)
            | NodeKind::Compare(_, _, lhs, rhs)
            | NodeKind::And(lhs, rhs)
            | NodeKind::Or(lhs, rhs) => (Some(*lhs), Some(*rhs), &[]),
            NodeKind::Chain(operands, _) => (None, None, operands),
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
    slots: Vec<NodeId>,
    root: NodeId,
}

impl Program {
    /// The node whose value is the program's.
    pub fn root(&self) -> NodeId {
        self.root
    }

    /// The node `id` identifies.
    pub fn node(&self, id: NodeId) -> &Node {
        &self.nodes[id.0 as usize]
    }

    /// How many slots the program has.
    pub fn slot_count(&self) -> usize {
        self.slots.len()
    }

    /// The node that computes `slot`'s value.
    pub fn initializer(&self, slot: Slot) -> NodeId {
        self.slots[slot.index()]
    }
}

/// Builds a [`Program`] node by node. A node can only refer to nodes and
/// slots added before it, and a slot only to a node added before it, so a
/// program never has a cycle.
#[derive(Default, Debug)]
pub struct ProgramBuilder {
    nodes: Vec<Node>,
    slots: Vec<NodeId>,
}

impl ProgramBuilder {
    /// An empty builder.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a node and returns its identifier.
    ///
    /// # Panics
    ///
    /// If an operand was not returned by this builder, or the program has
    /// `u32::MAX` nodes.
    pub fn add(&mut self, kind: NodeKind, span: Span) -> NodeId {
        let len = self.nodes.len();
        assert!(
            kind.operands().all(|operand| (operand.0 as usize) < len),
            "operands must be added first"
        );
        let has_slot = |slot: Slot| slot.index() < self.slots.len();
        match &kind {
            NodeKind::Chain(operands, comparisons) => assert!(
                operands.len() >= 3 && operands.len() == comparisons.len() + 1,
                "a chain has at least three operands, one more than its comparisons"
            ),
            NodeKind::Load(slot) => assert!(has_slot(*slot), "slots must be added first"),
            NodeKind::Object(object) => {
                assert_eq!(
                    object.shape.fields().len(),
                    object.fields.len(),
                    "an object has a source for each field"
                );
                for source in &object.fields {
                    match *source {
                        FieldSource::Slot(slot) => {
                            assert!(has_slot(slot), "slots must be added first");
                        }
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
        id
    }

    /// Adds a slot whose value `initializer` computes, and returns it.
    ///
    /// # Panics
    ///
    /// If `initializer` was not returned by this builder, or the program has
    /// `u32::MAX` slots.
    pub fn slot(&mut self, initializer: NodeId) -> Slot {
        assert!(
            (initializer.0 as usize) < self.nodes.len(),
            "initializers must be added first"
        );
        let slot = Slot::new(self.slots.len());
        self.slots.push(initializer);
        slot
    }

    /// The finished program, whose value is `root`'s.
    pub fn finish(self, root: NodeId) -> Program {
        assert!(
            (root.0 as usize) < self.nodes.len(),
            "root must be a node of the program"
        );
        Program {
            nodes: self.nodes,
            slots: self.slots,
            root,
        }
    }
}
