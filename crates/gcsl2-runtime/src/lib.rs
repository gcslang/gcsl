//! GCSL 2's values and evaluator.
//!
//! The runtime knows nothing of syntax or types. It runs [`ir::Program`]s,
//! which the checker produces with every operation resolved, and computes
//! [`Value`]s. Everything here can be shared between threads.
//!
//! Numbers follow Python's semantics, with one difference: a [`Float`] is
//! always finite. See [`Int`] and [`Float`].

mod error;
mod eval;
mod float;
mod int;
pub mod ir;
mod key;
mod lazy;
mod report;
pub mod types;
mod value;

pub use error::{ArithError, ErrorKind, EvalError, Sequence, TraceStep};
pub use eval::{MAX_CALL_DEPTH, evaluate, message};
pub use float::Float;
pub use int::{Int, MAX_INT_BITS};
pub use key::{Key, KeyFilter, written_name};
#[cfg(feature = "count-cells")]
pub use lazy::count;
pub use value::{FieldName, Function, List, Mark, MarkId, Marked, Object, Range, Shape, Value};

#[cfg(test)]
mod tests {
    use gcsl2_diagnostics::{FileId, SourceMap, Span, TextRange, TextSize};

    use super::*;
    use crate::ir::{
        ArithOp, BodyId, CmpKind, CmpOp, FieldSource, ListNode, ListSource, NodeId, NodeKind,
        NumKind, ObjectNode, Program, ProgramBuilder, SlotRef,
    };

    fn assert_send_sync<T: Send + Sync>() {}

    #[test]
    fn values_and_programs_can_be_shared_between_threads() {
        assert_send_sync::<Value>();
        assert_send_sync::<Program>();
        assert_send_sync::<EvalError>();
    }

    fn file() -> FileId {
        SourceMap::new().add("test", "")
    }

    fn span(start: u32) -> Span {
        Span::new(
            file(),
            TextRange::at(TextSize::new(start), TextSize::new(1)),
        )
    }

    #[test]
    fn evaluates_operands_in_order_and_reports_the_divisor() {
        let mut builder = ProgramBuilder::new();
        let one = builder.add(NodeKind::Const(Value::Int(Int::from(1))), span(0));
        let zero = builder.add(NodeKind::Const(Value::Int(Int::from(0))), span(4));
        let div = builder.add(
            NodeKind::Arith(ArithOp::FloorDiv, NumKind::Int, one, zero),
            span(0),
        );
        let error = evaluate(&builder.finish(div)).unwrap_err();
        assert_eq!(error.kind, ErrorKind::Arith(ArithError::DivisionByZero));
        assert_eq!(error.span, span(4));
    }

    #[test]
    fn deep_programs_do_not_overflow_the_stack() {
        // Far deeper than the parser allows: the evaluator does not recurse.
        let mut builder = ProgramBuilder::new();
        let mut node = builder.add(NodeKind::Const(Value::Int(Int::from(0))), span(0));
        for _ in 0..1_000_000 {
            let one = builder.add(NodeKind::Const(Value::Int(Int::from(1))), span(0));
            node = builder.add(
                NodeKind::Arith(ArithOp::Add, NumKind::Int, node, one),
                span(0),
            );
        }
        let float = builder.add(NodeKind::IntToFloat(node), span(0));
        let half = builder.add(
            NodeKind::Const(Value::Float(Float::new(0.5).unwrap())),
            span(0),
        );
        let sum = builder.add(
            NodeKind::Arith(ArithOp::Add, NumKind::Float, float, half),
            span(0),
        );
        let limit = builder.add(NodeKind::Const(Value::Int(Int::from(1_000_000))), span(0));
        let compare = builder.add(
            NodeKind::Compare(CmpOp::Gt, CmpKind::FloatInt, sum, limit),
            span(0),
        );
        let value = evaluate(&builder.finish(compare)).unwrap();
        assert!(matches!(value, Value::Bool(true)));
    }

    fn int(builder: &mut ProgramBuilder, value: i64) -> NodeId {
        builder.add(NodeKind::Const(Value::Int(Int::from(value))), span(0))
    }

    #[test]
    fn a_slot_is_computed_once_however_often_it_is_used() {
        // Each slot is twice the one before. Computing a slot again each time
        // it is used would take 2 ** 200 steps.
        let mut builder = ProgramBuilder::new();
        let one = int(&mut builder, 1);
        let mut slot = builder.slot(one);
        for _ in 0..200 {
            let a = builder.add(NodeKind::Load(SlotRef::local(slot)), span(0));
            let b = builder.add(NodeKind::Load(SlotRef::local(slot)), span(0));
            let sum = builder.add(NodeKind::Arith(ArithOp::Add, NumKind::Int, a, b), span(0));
            slot = builder.slot(sum);
        }
        let root = builder.add(NodeKind::Load(SlotRef::local(slot)), span(0));
        let value = evaluate(&builder.finish(root)).unwrap();
        assert_eq!(
            value.to_string(),
            "1606938044258990275541962092341162602522202993782792835301376"
        );
    }

    #[test]
    fn a_global_is_computed_once_however_many_fragments_read_it() {
        // Each fragment's one slot is twice the global of the fragment
        // before, which it reads twice: computing a global again each time
        // it is read would take 2 ** 200 steps.
        let mut builder = ProgramBuilder::new();
        let one = int(&mut builder, 1);
        let mut global = {
            let slot = builder.slot(one);
            builder.global(BodyId::ROOT, slot)
        };
        for _ in 0..200 {
            let root = builder.begin_fragment();
            let saved = builder.open_only(vec![root]);
            let a = builder.add(NodeKind::Global(global), span(0));
            let b = builder.add(NodeKind::Global(global), span(0));
            let sum = builder.add(NodeKind::Arith(ArithOp::Add, NumKind::Int, a, b), span(0));
            let slot = builder.slot(sum);
            global = builder.global(root, slot);
            builder.reopen_only(saved);
        }
        let entry = builder.begin_fragment();
        builder.open_only(vec![entry]);
        let root = builder.add(NodeKind::Global(global), span(0));
        let program = builder.finish(root);
        assert_eq!(program.fragment_count(), 202);
        assert_eq!(program.entry().index(), 201);
        // Numbered in its fragment, of which it is the one node.
        assert_eq!(
            program.fragment(program.entry()).node(program.root()).span,
            span(0)
        );
        let value = evaluate(&program).unwrap();
        assert_eq!(
            value.to_string(),
            "1606938044258990275541962092341162602522202993782792835301376"
        );
    }

    #[test]
    fn fragments_built_apart_read_each_other_through_their_links() {
        // `c` is 5; `b`, built apart, is twice its one global; `a`, built
        // apart, adds its two. Linked so that `b` reads `c` and `a` reads
        // `b` and `c`, numbered differently in each, the program's value is
        // 15.
        let apart = |globals: usize, make: &dyn Fn(&mut ProgramBuilder, &[NodeId]) -> NodeId| {
            let mut builder = ProgramBuilder::new();
            let reads: Vec<NodeId> = (0..globals)
                .map(|_| {
                    let global = builder.external_global();
                    builder.add(NodeKind::Global(global), span(0))
                })
                .collect();
            let value = make(&mut builder, &reads);
            let slot = builder.slot(value);
            let part = builder
                .finish_apart(value)
                .expect("one fragment, built apart");
            assert_eq!(part.global_count(), globals);
            assert!(!part.uses_tables());
            (part, slot)
        };
        let c = apart(0, &|builder, _| int(builder, 5));
        let b = apart(1, &|builder, reads| {
            let two = int(builder, 2);
            builder.add(
                NodeKind::Arith(ArithOp::Mul, NumKind::Int, reads[0], two),
                span(0),
            )
        });
        let a = apart(2, &|builder, reads| {
            builder.add(
                NodeKind::Arith(ArithOp::Add, NumKind::Int, reads[0], reads[1]),
                span(0),
            )
        });
        let mut builder = ProgramBuilder::new();
        let (global_a, global_b, global_c) = (
            builder.external_global(),
            builder.external_global(),
            builder.external_global(),
        );
        let root = builder.add(NodeKind::Global(global_a), span(0));
        let link =
            |(part, slot): (crate::ir::Part, crate::ir::Slot), links: &[_]| crate::ir::Linked {
                fragment: part.fragment().clone(),
                slot,
                links: links.into(),
            };
        let program = builder.finish_linked(
            root,
            vec![
                link(a, &[global_b, global_c]),
                link(b, &[global_c]),
                link(c, &[]),
            ],
        );
        assert_eq!(program.fragment_count(), 4);
        assert_eq!(evaluate(&program).unwrap().to_string(), "15");
    }

    #[test]
    fn a_builder_of_more_than_one_fragment_is_not_built_apart() {
        let mut builder = ProgramBuilder::new();
        let other = builder.begin_fragment();
        let saved = builder.open_only(vec![other]);
        let one = int(&mut builder, 1);
        builder.slot(one);
        builder.reopen_only(saved);
        let root = int(&mut builder, 2);
        assert!(builder.finish_apart(root).is_none());
    }

    #[test]
    fn going_back_forgets_what_was_added_to_other_fragments() {
        let mut builder = ProgramBuilder::new();
        let other = builder.begin_fragment();
        let saved = builder.open_only(vec![other]);
        let seven = int(&mut builder, 7);
        let kept = builder.slot(seven);
        builder.reopen_only(saved);
        let checkpoint = builder.checkpoint();
        let saved = builder.open_only(vec![other]);
        let eight = int(&mut builder, 8);
        let forgotten = builder.slot(eight);
        let global = builder.global(other, forgotten);
        builder.reopen_only(saved);
        builder.add(NodeKind::Global(global), span(0));
        builder.restore(checkpoint);
        let global = builder.global(other, kept);
        let root = builder.add(NodeKind::Global(global), span(0));
        let program = builder.finish(root);
        assert_eq!(program.global_count(), 1);
        assert_eq!(
            program
                .fragment(program.global(global).fragment)
                .body(BodyId::ROOT)
                .slot_count(),
            1
        );
        assert_eq!(evaluate(&program).unwrap().to_string(), "7");
    }

    #[test]
    fn going_back_forgets_nodes_across_the_builders_chunks() {
        // The builder keeps nodes in chunks of 4,096: go back from the
        // middle of one chunk to the middle of another.
        let mut builder = ProgramBuilder::new();
        let mut sum = int(&mut builder, 0);
        let add = |builder: &mut ProgramBuilder, sum: NodeId, n: usize| {
            (0..n).fold(sum, |sum, _| {
                let one = int(builder, 1);
                builder.add(
                    NodeKind::Arith(ArithOp::Add, NumKind::Int, sum, one),
                    span(0),
                )
            })
        };
        sum = add(&mut builder, sum, 3_000);
        let checkpoint = builder.checkpoint();
        add(&mut builder, sum, 5_000);
        builder.restore(checkpoint);
        sum = add(&mut builder, sum, 2);
        let value = evaluate(&builder.finish(sum)).unwrap();
        assert_eq!(value.to_string(), "3002");
    }

    #[test]
    fn a_slot_nobody_needs_is_never_computed() {
        let mut builder = ProgramBuilder::new();
        let one = int(&mut builder, 1);
        let zero = int(&mut builder, 0);
        let fails = builder.add(
            NodeKind::Arith(ArithOp::FloorDiv, NumKind::Int, one, zero),
            span(0),
        );
        builder.slot(fails);
        let two = int(&mut builder, 2);
        assert!(matches!(evaluate(&builder.finish(two)), Ok(Value::Int(_))));
    }

    #[test]
    fn long_chains_of_slots_do_not_overflow_the_stack() {
        let mut builder = ProgramBuilder::new();
        let zero = int(&mut builder, 0);
        let mut slot = builder.slot(zero);
        for _ in 0..1_000_000 {
            let previous = builder.add(NodeKind::Load(SlotRef::local(slot)), span(0));
            let one = int(&mut builder, 1);
            let sum = builder.add(
                NodeKind::Arith(ArithOp::Add, NumKind::Int, previous, one),
                span(0),
            );
            slot = builder.slot(sum);
        }
        let root = builder.add(NodeKind::Load(SlotRef::local(slot)), span(0));
        assert_eq!(
            evaluate(&builder.finish(root)).unwrap().to_string(),
            "1000000"
        );
    }

    fn shape(names: &[&str]) -> std::sync::Arc<Shape> {
        std::sync::Arc::new(Shape::new(
            names
                .iter()
                .map(|name| FieldName::named((*name).into(), (*name).into()))
                .collect::<Vec<_>>(),
        ))
    }

    #[test]
    fn deeply_nested_objects_are_computed_and_shown_without_overflowing() {
        // `{ a = { a = { … { a = 0 } … } } }`, a million deep.
        let mut builder = ProgramBuilder::new();
        let shape = shape(&["a"]);
        let mut inner = int(&mut builder, 0);
        for _ in 0..1_000_000 {
            let slot = builder.slot(inner);
            inner = builder.add(
                NodeKind::Object(ObjectNode {
                    keys: Vec::new(),
                    dynamic: Vec::new(),
                    shape: shape.clone(),
                    spreads: Vec::new(),
                    fields: vec![FieldSource::Slot(SlotRef::local(slot))],
                }),
                span(0),
            );
        }
        let value = evaluate(&builder.finish(inner)).unwrap();
        let shown = value.to_string();
        assert!(shown.starts_with("{ a = { a = "), "{}", &shown[..40]);
        assert!(shown.contains(" 0 }"));
        assert_eq!(shown.matches('{').count(), 1_000_000);
    }

    #[test]
    fn a_spread_shares_the_fields_it_copies() {
        // `base = { a = 1 // 0; b = 2 }`, then `{ ...base; b = 3 }.b`: the
        // copy's `a` is never computed, because nothing needs it.
        let mut builder = ProgramBuilder::new();
        let one = int(&mut builder, 1);
        let zero = int(&mut builder, 0);
        let fails = builder.add(
            NodeKind::Arith(ArithOp::FloorDiv, NumKind::Int, one, zero),
            span(0),
        );
        let a = builder.slot(fails);
        let two = int(&mut builder, 2);
        let b = builder.slot(two);
        let base = builder.add(
            NodeKind::Object(ObjectNode {
                keys: Vec::new(),
                dynamic: Vec::new(),
                shape: shape(&["a", "b"]),
                spreads: Vec::new(),
                fields: vec![
                    FieldSource::Slot(SlotRef::local(a)),
                    FieldSource::Slot(SlotRef::local(b)),
                ],
            }),
            span(0),
        );
        let three = int(&mut builder, 3);
        let new_b = builder.slot(three);
        let copy = builder.add(
            NodeKind::Object(ObjectNode {
                keys: Vec::new(),
                dynamic: Vec::new(),
                shape: shape(&["a", "b"]),
                spreads: vec![base],
                fields: vec![
                    FieldSource::Spread {
                        spread: 0,
                        field: 0,
                    },
                    FieldSource::Slot(SlotRef::local(new_b)),
                ],
            }),
            span(0),
        );
        let field = builder.add(NodeKind::Field(copy, 1), span(0));
        assert_eq!(evaluate(&builder.finish(field)).unwrap().to_string(), "3");
    }

    #[test]
    fn a_body_reads_the_slots_of_the_bodies_around_it() {
        let mut builder = ProgramBuilder::new();
        let one = int(&mut builder, 1);
        let outer = builder.slot(one);
        builder.begin_body(1);
        builder.add(NodeKind::Load(SlotRef { up: 1, slot: outer }), span(0));
        // The input, which is slot zero of the inner body.
        builder.add(NodeKind::Load(SlotRef::local(outer)), span(0));
        builder.end_body();
    }

    #[test]
    #[should_panic(expected = "operands must be added first, to the same body")]
    fn a_node_cannot_use_a_node_of_another_body() {
        let mut builder = ProgramBuilder::new();
        let one = int(&mut builder, 1);
        builder.begin_body(0);
        builder.add(NodeKind::Neg(NumKind::Int, one), span(0));
    }

    /// A list of one item, the value `inner` computes, `depth` deep.
    fn nested_list(builder: &mut ProgramBuilder, depth: usize) -> NodeId {
        let mut inner = int(builder, 0);
        for _ in 0..depth {
            let slot = builder.slot(inner);
            inner = builder.add(
                NodeKind::List(ListNode {
                    spreads: Vec::new(),
                    items: vec![ListSource::Slot(SlotRef::local(slot))],
                }),
                span(0),
            );
        }
        inner
    }

    #[test]
    fn deeply_nested_lists_are_computed_shown_and_dropped_without_overflowing() {
        let mut builder = ProgramBuilder::new();
        let list = nested_list(&mut builder, 1_000_000);
        let value = evaluate(&builder.finish(list)).unwrap();
        let shown = value.to_string();
        assert!(shown.starts_with("[[[["));
        assert_eq!(shown.matches('[').count(), 1_000_000);
        drop(value);
    }

    #[test]
    fn deeply_nested_lists_are_compared_without_overflowing() {
        let mut builder = ProgramBuilder::new();
        let left = nested_list(&mut builder, 1_000_000);
        let right = nested_list(&mut builder, 1_000_000);
        let equal = builder.add(
            NodeKind::Compare(CmpOp::Eq, CmpKind::Deep, left, right),
            span(0),
        );
        let value = evaluate(&builder.finish(equal)).unwrap();
        assert!(matches!(value, Value::Bool(true)));
    }

    #[test]
    fn lists_and_objects_nested_in_turn_are_dropped_without_overflowing() {
        // `[{ a = [{ a = … }] }]`, half a million of each.
        let mut builder = ProgramBuilder::new();
        let shape = shape(&["a"]);
        let mut inner = int(&mut builder, 0);
        for _ in 0..500_000 {
            let slot = builder.slot(inner);
            let object = builder.add(
                NodeKind::Object(ObjectNode {
                    keys: Vec::new(),
                    dynamic: Vec::new(),
                    shape: shape.clone(),
                    spreads: Vec::new(),
                    fields: vec![FieldSource::Slot(SlotRef::local(slot))],
                }),
                span(0),
            );
            let slot = builder.slot(object);
            inner = builder.add(
                NodeKind::List(ListNode {
                    spreads: Vec::new(),
                    items: vec![ListSource::Slot(SlotRef::local(slot))],
                }),
                span(0),
            );
        }
        let value = evaluate(&builder.finish(inner)).unwrap();
        assert!(value.to_string().starts_with("[{ a = [{ a = "));
        drop(value);
    }
}
